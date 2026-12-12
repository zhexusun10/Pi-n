//! Foreground scripts run once per admitted event, before its coding agent wakes.
use super::output::{self, Kind};
use crate::process_control;
use serde::Serialize;
use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct ScriptResult {
    path: String,
    program: String,
    args: Vec<String>,
    cwd: String,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    error: Option<String>,
}

pub(super) fn program(cwd: &Path, name: &str, args: &[String]) -> Command {
    let path = Path::new(name);
    let mut cmd = if path.components().count() > 1 {
        Command::new(crate::native::host_path(&cwd.join(path)))
    } else {
        Command::new(path)
    };
    cmd.args(args);
    cmd
}

pub(super) fn command(path: &Path) -> Command {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Let an executable script select its own interpreter via its shebang.
        if path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        {
            return Command::new(path);
        }
    }
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let interpreter = match extension.as_str() {
        "js" | "cjs" | "mjs" => "node",
        "py" if cfg!(windows) => "python",
        "py" => "python3",
        "sh" => "sh",
        "bash" => "bash",
        "ps1" if cfg!(windows) => "powershell",
        "ps1" => "pwsh",
        _ => return Command::new(path),
    };
    let mut command = Command::new(interpreter);
    // A redirected Python stdin can default to the Windows system code page.
    // The event and any JSON reply on our pipes are always UTF-8.
    if extension == "py" {
        command.env("PYTHONIOENCODING", "utf-8");
    }
    if extension == "ps1" {
        command.args(["-NoProfile", "-NonInteractive", "-File"]);
    }
    command.arg(path);
    command
}

// Drain both pipes concurrently. Large data is spooled while the process runs;
// only complete, unmodified JSON can decide whether to deliver an instruction.
struct Capture(mpsc::Receiver<Result<(String, bool), String>>);

impl Capture {
    fn start(pipe: impl Read + Send + 'static, directory: &Path, kind: Kind) -> Self {
        let directory = directory.to_owned();
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(output::capture(pipe, &directory, kind));
        });
        Self(done)
    }

    fn finish(self) -> (String, bool, Option<String>) {
        match self.0.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok((text, truncated))) => (text, truncated, None),
            Ok(Err(e)) => (String::new(), true, Some(e)),
            Err(e) => (
                String::new(),
                true,
                Some(format!("Output capture did not finish: {e}")),
            ),
        }
    }
}

fn execute(
    mut command: Command,
    context: &Context<'_>,
    timeout: Duration,
    kind: Kind,
    result: &mut ScriptResult,
) -> Result<(), String> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process_control::configure_command(&mut command);
    let (mut child, tree) = process_control::spawn_tracked(&mut command, None)?;
    let stdout = Capture::start(child.stdout.take().unwrap(), context.directory, kind);
    let err_kind = if matches!(kind, Kind::Control) {
        Kind::Diagnostic
    } else {
        Kind::Command
    };
    let stderr = Capture::start(child.stderr.take().unwrap(), context.directory, err_kind);
    let mut stdin = child.stdin.take().unwrap();
    let event = context.event.to_owned();
    thread::spawn(move || {
        // Scripts are free to finish without consuming the event.
        let _ = writeln!(stdin, "{event}");
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(e) => break Err(e.to_string()),
            Ok(None) if Instant::now() >= deadline => {
                break Err(format!("Script timed out after {timeout:?}"))
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    };
    tree.mark_reaped_if_empty();
    tree.terminate();
    if status.is_err() {
        let _ = child.wait();
    }
    let mut errors = Vec::new();
    match status {
        Ok(status) => {
            result.exit_code = status.code();
            if !status.success() {
                errors.push(format!("Script failed ({status})"));
            }
        }
        Err(error) => errors.push(error),
    }
    let (out, out_truncated, out_error) = stdout.finish();
    let (err, err_truncated, err_error) = stderr.finish();
    result.stdout = out;
    result.stderr = err;
    result.stdout_truncated = out_truncated;
    result.stderr_truncated = err_truncated;
    errors.extend(out_error);
    errors.extend(err_error);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

pub(super) struct Context<'a> {
    pub project: &'a str,
    pub directory: &'a Path,
    pub event: &'a str,
    pub source_log: Option<&'a (std::path::PathBuf, u64)>,
}

impl Context<'_> {
    fn configure(&self, command: &mut Command) {
        command
            .current_dir(self.project)
            .env("PI_N_PROJECT", self.project)
            .env("PI_N_HOOK_DIR", crate::native::host_path(self.directory))
            .env(
                "PI_N_LOCAL_DATA",
                crate::native::host_path(&self.directory.join("localData")),
            )
            .env_remove("PI_N_HOOK_URL")
            .env_remove("PI_N_HOOK_TOKEN")
            .env_remove("PI_N_SOURCE_LOG")
            .env_remove("PI_N_SOURCE_LOG_BYTES");
        if let Some((path, end)) = self.source_log {
            command
                .env("PI_N_SOURCE_LOG", path)
                .env("PI_N_SOURCE_LOG_BYTES", end.to_string());
        }
    }

    pub(super) fn output(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        self.command_output(program, args, timeout, Kind::Command)
    }

    pub(super) fn handler_command(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        self.command_output(program, args, timeout, Kind::Control)
    }

    fn command_output(
        &self,
        name: &str,
        args: &[String],
        timeout: Duration,
        kind: Kind,
    ) -> Result<String, String> {
        let mut cmd = program(Path::new(self.project), name, args);
        self.configure(&mut cmd);
        let mut result = ScriptResult::default();
        execute(cmd, self, timeout, kind, &mut result)?;
        Ok(result.stdout)
    }

    pub(super) fn run(&self, script: &str) -> serde_json::Value {
        serde_json::json!(self.invoke(script, Kind::Command))
    }

    pub(super) fn script_output(&self, script: &str) -> Result<String, String> {
        let result = self.invoke(script, Kind::Control);
        if let Some(error) = result.error {
            return Err(error);
        }
        Ok(result.stdout)
    }

    fn invoke(&self, script: &str, kind: Kind) -> ScriptResult {
        let path = crate::native::host_path(&self.directory.join(script));
        let mut command = command(&path);
        self.configure(&mut command);
        let mut result = ScriptResult {
            path: path.to_string_lossy().into_owned(),
            program: command.get_program().to_string_lossy().into_owned(),
            args: command
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            cwd: self.project.into(),
            ..ScriptResult::default()
        };
        result.error = if path.is_file() {
            execute(command, self, TIMEOUT, kind, &mut result).err()
        } else {
            Some("Trigger script is missing or is not a regular file".into())
        };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_pipe_python_scripts_use_utf8_for_redirected_io() {
        let python = command(Path::new("scripts/receive.py"));
        assert!(python.get_envs().any(|(key, value)| {
            key == "PYTHONIOENCODING" && value.is_some_and(|encoding| encoding == "utf-8")
        }));
    }

    #[test]
    fn project_hook_trigger_script_bounds_output_and_reports_timeout() {
        let mut command = Command::new("node");
        command.args(["-e", "process.stdout.write('x'.repeat(100000)); process.stderr.write('failed'); setInterval(()=>{},1000)"]);
        let mut result = ScriptResult::default();
        let dir = tempfile::tempdir().unwrap();
        let context = Context {
            project: dir.path().to_str().unwrap(),
            directory: dir.path(),
            event: "{}",
            source_log: None,
        };
        let error = execute(
            command,
            &context,
            Duration::from_secs(2),
            Kind::Command,
            &mut result,
        )
        .unwrap_err();
        assert!(error.contains("timed out"));
        assert_eq!(result.stdout.len(), output::COMMAND);
        assert!(result.stdout.contains("grep: "));
        assert!(result.stdout_truncated);
        assert_eq!(result.stderr, "failed");
        assert!(!result.stderr_truncated);
        assert_eq!(result.exit_code, None);
    }
}

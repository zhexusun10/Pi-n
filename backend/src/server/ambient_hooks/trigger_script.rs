//! Foreground scripts run once per admitted event, before its coding agent wakes.
use crate::process_control;
use serde::Serialize;
use std::{
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(120);
const OUTPUT_LIMIT: usize = 32 * 1024;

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

fn command(path: &Path) -> Command {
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
    if extension == "ps1" {
        command.args(["-NoProfile", "-NonInteractive", "-File"]);
    }
    command.arg(path);
    command
}

// Both pipes must drain while the script runs, even after their retained prefix fills.
struct Capture {
    prefix: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<io::Result<()>>,
}

impl Capture {
    fn start(mut pipe: impl Read + Send + 'static) -> Self {
        let prefix = Arc::new(Mutex::new(Vec::new()));
        let buffer = Arc::clone(&prefix);
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            let mut read = || -> io::Result<()> {
                let mut chunk = [0; 8192];
                loop {
                    let size = pipe.read(&mut chunk)?;
                    if size == 0 {
                        return Ok(());
                    }
                    let mut bytes = buffer.lock().unwrap();
                    let keep = size.min(OUTPUT_LIMIT + 1 - bytes.len());
                    bytes.extend_from_slice(&chunk[..keep]);
                }
            };
            let _ = tx.send(read());
        });
        Self { prefix, done }
    }

    fn finish(self) -> (String, bool, Option<String>) {
        let error = match self.done.recv_timeout(Duration::from_secs(2)) {
            Ok(result) => result.err().map(|e| e.to_string()),
            Err(e) => Some(format!("Output capture did not finish: {e}")),
        };
        let bytes = self.prefix.lock().unwrap();
        let truncated = bytes.len() > OUTPUT_LIMIT || error.is_some();
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(OUTPUT_LIMIT)]).into_owned();
        (text, truncated, error)
    }
}

fn execute(
    mut command: Command,
    event: String,
    timeout: Duration,
    result: &mut ScriptResult,
) -> Result<(), String> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process_control::configure_command(&mut command);
    let (mut child, tree) = process_control::spawn_tracked(&mut command, None)?;
    let stdout = Capture::start(child.stdout.take().unwrap());
    let stderr = Capture::start(child.stderr.take().unwrap());
    let mut stdin = child.stdin.take().unwrap();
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

pub(super) fn run(
    script: &str,
    directory: &Path,
    repository: &str,
    event: String,
) -> serde_json::Value {
    let path = crate::native::host_path(&directory.join(script));
    let mut command = command(&path);
    command
        .current_dir(repository)
        .env("PI_N_PROJECT", repository)
        .env("PI_N_HOOK_DIR", crate::native::host_path(directory));
    let mut result = ScriptResult {
        path: path.to_string_lossy().into_owned(),
        program: command.get_program().to_string_lossy().into_owned(),
        args: command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
        cwd: repository.into(),
        ..ScriptResult::default()
    };
    result.error = if path.is_file() {
        execute(command, event, TIMEOUT, &mut result).err()
    } else {
        Some("Trigger script is missing or is not a regular file".into())
    };
    serde_json::json!(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_hook_trigger_script_bounds_output_and_reports_timeout() {
        let mut command = Command::new("node");
        command.args(["-e", "process.stdout.write('x'.repeat(100000)); process.stderr.write('failed'); setInterval(()=>{},1000)"]);
        let mut result = ScriptResult::default();
        let error = execute(command, "{}".into(), Duration::from_secs(2), &mut result).unwrap_err();
        assert!(error.contains("timed out"));
        assert_eq!(result.stdout.len(), OUTPUT_LIMIT);
        assert!(result.stdout_truncated);
        assert_eq!(result.stderr, "failed");
        assert!(!result.stderr_truncated);
        assert_eq!(result.exit_code, None);
    }
}

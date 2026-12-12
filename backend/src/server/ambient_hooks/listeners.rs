//! The sidecar owns a group of supervised process trees per Hook.
use super::*;
use crate::process_control::{self, ProcessTree};
use std::{
    collections::HashMap,
    process::{Child, Command, Stdio},
    sync::{mpsc, MutexGuard},
    time::Duration,
};

struct Listener {
    stop: mpsc::Sender<()>,
    sink: Option<Arc<stream::Sink>>,
    thread: thread::JoinHandle<()>,
}

impl Listener {
    fn stop(self) {
        if let Some(sink) = self.sink {
            sink.stopped.store(true, Ordering::Release);
        }
        let _ = self.stop.send(());
        let _ = self.thread.join();
    }
}

static EDITS: Mutex<()> = Mutex::new(());
pub(super) fn edit_guard() -> Result<MutexGuard<'static, ()>, String> {
    EDITS.lock().map_err(|e| e.to_string())
}

#[derive(Default)]
struct Registry {
    listeners: HashMap<PathBuf, Vec<Listener>>,
    closing: BTreeSet<PathBuf>,
}
fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

pub(super) fn script_path(directory: &Path, script: &str) -> Result<PathBuf, String> {
    let path = directory.join(script);
    if !path.is_file() {
        return Err(format!("Listener script is not a file: {script}"));
    }
    Ok(path)
}

fn spawn(command: &mut Command) -> Result<(Child, ProcessTree), String> {
    process_control::configure_command(command);
    process_control::spawn_tracked(command, None)
}

fn supervise(
    mut child: Child,
    mut tree: ProcessTree,
    mut command: Command,
    stop: mpsc::Receiver<()>,
    name: PathBuf,
    sink: Option<Arc<stream::Sink>>,
) {
    loop {
        // A fresh child has a fresh pipe. Read concurrently so neither a full
        // pipe nor a program waiting indefinitely for input blocks supervision.
        let reader = child
            .stdout
            .take()
            .zip(sink.clone())
            .map(|(pipe, sink)| thread::spawn(move || sink.read(pipe)));
        let stopping = loop {
            if !matches!(
                stop.recv_timeout(Duration::from_millis(150)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break true;
            }
            match child.try_wait() {
                Ok(None) => continue,
                Ok(Some(status)) => eprintln!("Hook listener {} exited ({status})", name.display()),
                Err(error) => eprintln!("Cannot observe Hook listener {}: {error}", name.display()),
            }
            tree.mark_reaped_if_empty();
            break false;
        };
        tree.terminate();
        let _ = child.wait();
        if let Some(reader) = reader {
            // Drain complete lines on natural exit. On replacement the sink is
            // cancelled before termination, including retries under backpressure.
            let _ = reader.join();
        }
        if stopping {
            return;
        }
        // Also bound retries for scripts that exit successfully instead of watching.
        let mut delay = Duration::from_secs(2);
        loop {
            if !matches!(
                stop.recv_timeout(delay),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            match spawn(&mut command) {
                Ok(next) => {
                    (child, tree) = next;
                    break;
                }
                Err(error) => eprintln!("Cannot restart Hook listener {}: {error}", name.display()),
            }
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }
}

/// Called under the edit guard before publishing a different receiver snapshot.
pub(super) fn stop(directory: &Path) -> Result<(), String> {
    let previous = registry()
        .lock()
        .map_err(|e| e.to_string())?
        .listeners
        .remove(directory);
    if let Some(group) = previous {
        for listener in group {
            listener.stop();
        }
    }
    Ok(())
}

pub(super) fn start_group(
    root: &Path,
    directory: &Path,
    service: Weak<Service>,
    id: &str,
    active: &ActiveHook,
    url: &str,
    token: &str,
) -> Result<(), String> {
    let mut registry = registry().lock().map_err(|e| e.to_string())?;
    if registry.closing.contains(root) {
        return Err("Sidecar is shutting down".into());
    }
    let mut commands = Vec::new();
    if let Source::Managed {
        program,
        script,
        args,
    } = &active.definition.source
    {
        let mut command = Command::new(program);
        command
            .arg(crate::native::host_path(&script_path(directory, script)?))
            .args(args);
        commands.push((command, None));
    }
    for listener in active
        .definition
        .compact
        .iter()
        .flat_map(|plan| &plan.listeners)
    {
        let command = match listener.program() {
            compact::Program::Script(path) => {
                trigger_script::command(&crate::native::host_path(&script_path(directory, path)?))
            }
            compact::Program::Command { program, args } => {
                trigger_script::program(directory, program, args)
            }
        };
        let sink = matches!(listener, compact::Listener::Pipe { .. }).then(|| {
            Arc::new(stream::Sink {
                service: service.clone(),
                root: root.to_owned(),
                directory: directory.to_owned(),
                id: id.to_owned(),
                active: active.clone(),
                stopped: AtomicBool::new(false),
            })
        });
        commands.push((command, sink));
    }
    if commands.is_empty() {
        return Ok(());
    }
    let mut group = Vec::new();
    for (command, sink) in commands {
        match start(directory, &active.repository, url, token, command, sink) {
            Ok(listener) => group.push(listener),
            Err(error) => {
                for listener in group {
                    listener.stop();
                }
                return Err(error);
            }
        }
    }
    registry.listeners.insert(directory.to_owned(), group);
    Ok(())
}

fn start(
    directory: &Path,
    repo: &str,
    url: &str,
    token: &str,
    mut command: Command,
    sink: Option<Arc<stream::Sink>>,
) -> Result<Listener, String> {
    // A canonical draft directory can carry Windows' verbatim prefix. Keep
    // that identity in the registry, not in the interpreter's module argv.
    let host_directory = crate::native::host_path(directory);
    command
        .current_dir(&host_directory)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .env("PI_N_HOOK_DIR", &host_directory)
        .env("PI_N_LOCAL_DATA", host_directory.join("localData"))
        .env_remove("PI_N_SOURCE_LOG")
        .env_remove("PI_N_SOURCE_LOG_BYTES")
        .env("PI_N_PROJECT", repo);
    if sink.is_some() {
        command
            .stdout(Stdio::piped())
            .env_remove("PI_N_HOOK_URL")
            .env_remove("PI_N_HOOK_TOKEN")
            .env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8");
    } else {
        command
            .stdout(Stdio::null())
            .env("PI_N_HOOK_URL", url)
            .env("PI_N_HOOK_TOKEN", token);
    }
    let (child, tree) = spawn(&mut command)
        .map_err(|e| format!("hook.json saved, listener failed to start: {e}"))?;
    let cleanup = tree.clone();
    let (stop, rx) = mpsc::channel();
    let name = directory.to_owned();
    let output = sink.clone();
    let thread = thread::Builder::new()
        .name("pi-n-hook-listener".into())
        .spawn(move || supervise(child, tree, command, rx, name, output))
        .inspect_err(|_| cleanup.terminate())
        .map_err(|e| e.to_string())?;
    Ok(Listener { stop, sink, thread })
}

pub(in crate::server) fn shutdown(root: &Path) {
    let Ok(_edit) = edit_guard() else {
        return;
    };
    let Ok(mut registry) = registry().lock() else {
        return;
    };
    registry.closing.insert(root.to_owned());
    let keys: Vec<_> = registry
        .listeners
        .keys()
        .filter(|path| path.starts_with(root))
        .cloned()
        .collect();
    for key in keys {
        if let Some(group) = registry.listeners.remove(&key) {
            for listener in group {
                listener.stop();
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn managed_relative_listener_launches_from_a_canonical_windows_hook_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        struct Stop(PathBuf);
        impl Drop for Stop {
            fn drop(&mut self) {
                shutdown(&self.0);
            }
        }
        let _stop = Stop(root.clone());
        let dir = root.join("Hook 乙");
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::write(dir.join("scripts").join("watch.cjs"),
            "require('node:fs').writeFileSync('ready.json',JSON.stringify([process.cwd(),process.env.PI_N_HOOK_DIR]));setInterval(()=>{},1000);").unwrap();
        let repo = crate::native::host_path(&root);
        let ready = dir.join("ready.json");
        for script in ["scripts/watch.cjs", r"scripts\watch.cjs"] {
            let active: ActiveHook = serde_json::from_value(json!({"repository":repo,
                "definition":{"name":"test","wakeEvent":"x", "dynamicPrompt":"test",
                    "source":{"type":"managed","program":"node","script":script}}
            }))
            .unwrap();
            {
                let _edit = edit_guard().unwrap();
                start_group(&root, &dir, Weak::new(), "test", &active, "", "").unwrap();
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let record: Vec<String> = loop {
                if let Some(value) = fs::read(&ready)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                {
                    break value;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "listener never started for {script}"
                );
                thread::sleep(Duration::from_millis(30));
            };
            let host = crate::native::host_path(&dir)
                .to_string_lossy()
                .into_owned();
            assert_eq!(record, [host.clone(), host]);
            {
                let _edit = edit_guard().unwrap();
                stop(&dir).unwrap();
            }
            fs::remove_file(&ready).unwrap();
        }
    }
}

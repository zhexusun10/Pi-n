//! One foreground listener process tree per managed Hook, owned by the running sidecar.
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
    thread: thread::JoinHandle<()>,
}

impl Listener {
    fn stop(self) {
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
    listeners: HashMap<PathBuf, Listener>,
    closing: BTreeSet<PathBuf>,
}
fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn script_path(root: &Path, directory: &Path, script: &str) -> Result<PathBuf, String> {
    let path = script_destination(directory, script)?;
    crate::path_safety::real_child_path(root, &path, true)?
        .ok_or_else(|| format!("Listener script is missing: {script}"))
}

pub(super) fn validate_source(
    root: &Path,
    directory: &Path,
    source: &Source,
) -> Result<(), String> {
    if let Source::Managed {
        program, script, ..
    } = source
    {
        if program.trim().is_empty() {
            return Err("Managed listener requires an interpreter".into());
        }
        script_path(root, directory, script)?;
    }
    Ok(())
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
) {
    loop {
        loop {
            if !matches!(
                stop.recv_timeout(Duration::from_millis(150)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                tree.terminate();
                let _ = child.wait();
                return;
            }
            match child.try_wait() {
                Ok(None) => continue,
                Ok(Some(status)) => eprintln!("Hook listener {} exited ({status})", name.display()),
                Err(error) => eprintln!("Cannot observe Hook listener {}: {error}", name.display()),
            }
            tree.mark_reaped_if_empty();
            tree.terminate();
            let _ = child.wait();
            break;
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

/// Call under the edit guard so an older save cannot replace a newer listener.
pub(super) fn apply(
    root: &Path,
    directory: &Path,
    repo: &str,
    source: &Source,
    url: &str,
    token: &str,
) -> Result<(), String> {
    let mut registry = registry().lock().map_err(|e| e.to_string())?;
    if registry.closing.contains(root) {
        return Err("Sidecar is shutting down".into());
    }
    if let Some(previous) = registry.listeners.remove(directory) {
        previous.stop();
    }
    let Source::Managed {
        program,
        script,
        args,
    } = source
    else {
        return Ok(());
    };
    let path = script_path(root, directory, script)?;
    let mut command = Command::new(program);
    command
        .arg(path)
        .args(args)
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .env("PI_N_HOOK_DIR", directory)
        .env("PI_N_PROJECT", repo)
        .env("PI_N_HOOK_URL", url)
        .env("PI_N_HOOK_TOKEN", token);
    let (child, tree) = spawn(&mut command)
        .map_err(|e| format!("hook.json saved, listener failed to start: {e}"))?;
    let cleanup = tree.clone();
    let (stop, rx) = mpsc::channel();
    let name = directory.to_owned();
    let thread = thread::Builder::new()
        .name("pi-n-hook-listener".into())
        .spawn(move || supervise(child, tree, command, rx, name))
        .inspect_err(|_| cleanup.terminate())
        .map_err(|e| e.to_string())?;
    registry
        .listeners
        .insert(directory.to_owned(), Listener { stop, thread });
    Ok(())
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
        if let Some(listener) = registry.listeners.remove(&key) {
            listener.stop();
        }
    }
}

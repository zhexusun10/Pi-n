//! Relocatable, zero-argument ACP entry for desktop bundles and archives.
//! Keep this a std-only shim: no web server, workbench or package manager.
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn node(root: &Path) -> Result<PathBuf, String> {
    if root.join(".pi-n-desktop-stage.json").is_file() {
        // Never fall back to a project's Node if the desktop installation is broken.
        let relative = if cfg!(windows) {
            "node/node.exe"
        } else {
            "node/bin/node"
        };
        let binary = root
            .parent()
            .ok_or("Missing desktop resources")?
            .join(relative);
        return binary
            .is_file()
            .then_some(binary)
            .ok_or_else(|| "Missing bundled Node.js".into());
    }
    // Standalone archives require system Node. In particular, never use the
    // implicit Windows executable search in the client's working directory.
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| "Node.js 22.19+ is required on PATH".into())
}

fn launch() -> Result<ExitCode, String> {
    let exe = env::current_exe().map_err(|error| error.to_string())?;
    let root = exe.parent().ok_or("Cannot locate Piⁿ runtime")?;
    let entry = root.join("engine/entrypoint.mjs");
    if !entry.is_file() {
        return Err("Missing engine/entrypoint.mjs next to pi-n-acp".into());
    }
    let mut command = Command::new(node(root)?);
    command.arg(entry).arg("acp").args(env::args_os().skip(1));
    // Preserve the client's cwd, stdin, stdout, cancellation and terminal auth arguments.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().to_string())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let status = command
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .status()
            .map_err(|e| e.to_string())?;
        Ok(if status.success() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }
}

fn main() -> ExitCode {
    launch().unwrap_or_else(|error| {
        eprintln!("Piⁿ ACP: {error}");
        ExitCode::FAILURE
    })
}

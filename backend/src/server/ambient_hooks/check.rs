//! A one-shot CLI asks the running receiver to reconcile this registration.
//! The CLI never starts a server, reads the sender's credentials or posts an event.
use super::*;
use std::{net::TcpStream, time::Duration};

fn bash_path(path: &Path) -> Result<String, String> {
    let path = crate::native::host_path(path);
    let text = path.to_str().ok_or("Invalid Pi-n executable path")?;
    if text.contains(['\r', '\n']) {
        return Err("Invalid Pi-n executable path".into());
    }
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    Ok(format!("'{}'", text.replace('\'', "'\\''")))
}

pub(super) fn command(id: &str) -> Result<Option<String>, String> {
    let Some(port) = bound_server_port_value() else {
        return Ok(None);
    };
    let id = Uuid::parse_str(id).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let executable = bash_path(&exe)?;
    Ok(Some(format!("{executable} --check-hook {port} {id}")))
}

// The watcher returns only an allowlisted projection. Resolve the title off its
// thread so a long conversation replay can't stall unrelated Hook updates.
pub(super) fn inspect(service: &Arc<Service>, root: &Path, id: &str) -> Result<Value, String> {
    let mut report = changes::check(root, id)?;
    let target = (report["targetRunId"].as_str(), report["project"].as_str());
    if let (Some(run), Some(project)) = target {
        let invalid = |reason: &str| {
            Problem::target(reason)
                .for_format(report["format"] == "legacy")
                .report("invalid")
        };
        let state = match history(run.to_owned(), service) {
            Ok(state) => state,
            Err(_) => return Ok(invalid("Target conversation unavailable")),
        };
        let mode = match target_mode(project, &state) {
            Ok(mode) => mode,
            Err(reason) => return Ok(invalid(&reason)),
        };
        report["targetMode"] = json!(mode);
        // Don't substitute the first user message for an absent explicit title.
        if let Some(title) = state.title {
            report["targetTitle"] = json!(title.chars().take(160).collect::<String>());
        }
    }
    Ok(report)
}

/// CLI failures concern the check itself. Never advise editing a valid Hook
/// to fix a stale command or a receiver that cannot be reached.
pub fn check_hook_report(args: &[String]) -> Value {
    check_hook(args).unwrap_or_else(|error| {
        let (code, message, hint) = match error.as_str() {
            "Unknown Hook ID" => ("unknown_hook", "Unknown Hook ID",
                "Use the check command for this draft in the current Pi-n instance."),
            "Invalid Pi-n port" | "Invalid Hook ID" | "Usage: --check-hook <port> <hook-id>" =>
                ("invalid_command", "Usage: --check-hook <port> <hook-id>",
                 "Run the complete command supplied with this draft, preserving the executable path, port and Hook ID."),
            _ => ("check_unavailable", "No valid response from the Hook receiver",
                "Check that Pi-n is running and use the current check command for this Hook."),
        };
        json!({"status":"error", "code":code, "error":message, "hint":hint, "retryable":false})
    })
}

/// Called by the executable before normal sidecar initialization.
pub fn check_hook(args: &[String]) -> Result<Value, String> {
    let [port, id] = args else {
        return Err("Usage: --check-hook <port> <hook-id>".into());
    };
    let port = port.parse::<u16>().map_err(|_| "Invalid Pi-n port")?;
    let id = Uuid::parse_str(id).map_err(|_| "Invalid Hook ID")?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|_| "Pi-n is unavailable. Use the current Hook check command.")?;
    let timeout = Some(Duration::from_secs(12));
    socket
        .set_write_timeout(timeout)
        .and_then(|_| socket.set_read_timeout(timeout))
        .map_err(|e| e.to_string())?;
    write!(socket, "POST /ambient/{id}/check HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}")
        .map_err(|e| e.to_string())?;
    let mut response = String::new();
    socket
        .take(32 * 1024)
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    let (headers, body) = response
        .split_once("\r\n\r\n")
        .ok_or("Missing Pi-n response")?;
    let report: Value = serde_json::from_str(body).map_err(|_| "Invalid Pi-n response")?;
    if !headers.starts_with("HTTP/1.1 200 ") || !report["status"].is_string() {
        let message = report["error"].as_str().unwrap_or("Hook check failed");
        return Err(message.to_owned());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_check_quotes_the_installed_executable_for_bash() {
        let exe = Path::new("Pi^n 安装/O'Brien $HOME/$(test)/pi-n");
        assert_eq!(
            bash_path(exe).unwrap(),
            "'Pi^n 安装/O'\\''Brien $HOME/$(test)/pi-n'"
        );
        assert!(bash_path(Path::new("pi\nn")).is_err());
        assert!(check_hook(&["123".into(), "not-an-id".into()]).is_err());
        let invalid = check_hook_report(&["123".into(), "not-an-id".into()]);
        assert_eq!(invalid["code"], "invalid_command");
        assert_eq!(invalid["status"], "error");
        assert_eq!(invalid["retryable"], false);
    }
}

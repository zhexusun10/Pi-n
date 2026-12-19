//! A sidebar Run can own many Pi sessions. Export only its main conversation:
//! the Planner for a graph, or the current task's shared session for a serial Run.
use super::*;
use std::{path::Path, process::Command, time::Duration};

pub(super) fn main_session_file(
    root: &Path,
    state: &Snapshot,
) -> Result<Option<(PathBuf, String)>, String> {
    Uuid::parse_str(&state.run_id).map_err(|_| "Invalid Run ID")?;
    let (bucket, owner, session) = if state.plan_type.as_deref() == Some("serial") {
        let Some(task) = state.graph.nodes.first() else {
            return Ok(None);
        };
        let Some(current) = state
            .executions
            .iter()
            .rev()
            .find(|e| e.node == task.id && !state.superseded_execution_ids.contains(&e.id))
        else {
            return Ok(None);
        };
        // A follow-up using the same session appends in its original execution directory.
        let origin = state
            .executions
            .iter()
            .find(|e| e.node == task.id && e.session_id == current.session_id)
            .unwrap();
        ("sessions", &origin.id, &current.session_id)
    } else {
        ("planner-sessions", &state.run_id, &state.run_id)
    };
    session_file(root, bucket, owner, session)
}

pub(super) fn session_file(
    root: &Path,
    bucket: &str,
    owner: &str,
    session: &str,
) -> Result<Option<(PathBuf, String)>, String> {
    Uuid::parse_str(owner).map_err(|_| "Invalid Pi session owner")?;
    Uuid::parse_str(session).map_err(|_| "Invalid Pi session ID")?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let Some(dir) =
        crate::path_safety::real_child_path(&root, &root.join(bucket).join(owner), false)?
    else {
        return Ok(None);
    };
    let suffix = format!("_{session}.jsonl");
    let mut found = None;
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_name().to_string_lossy().ends_with(&suffix) {
            continue;
        }
        if found.is_some() {
            return Err("Ambiguous main Pi session".into());
        }
        if let Some(path) = crate::path_safety::real_child_path(&root, &entry.path(), true)? {
            found = Some((path, session.to_owned()));
        }
    }
    Ok(found)
}

pub(super) fn export_main_session(
    run: String,
    service: &Arc<Service>,
) -> super::ApiResult<serde_json::Value> {
    let state = history(run.clone(), service)?;
    if state.run_id != run {
        return Err(super::ApiError::conflict("Run identity mismatch"));
    }
    let Some((file, session)) = main_session_file(&service_data_root(service)?, &state)? else {
        return Ok(serde_json::Value::Null);
    };
    let installation = crate::native::installation_root();
    let mut cmd = Command::new(crate::native::trusted_node()?);
    cmd.current_dir(&installation)
        .arg(crate::native::host_path(
            &installation.join("engine/entrypoint.mjs"),
        ))
        .arg("--pi-n-export-session")
        .arg(crate::native::host_path(&file))
        .arg(session)
        .arg(&run)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .env("PI_N_ACTIVE_RUN_ID", &run);
    crate::native::bind_baseline_context(&mut cmd);
    let output = crate::environment::controlled_output_with_limits(
        cmd,
        Some(Duration::from_secs(45)),
        64 * 1024 * 1024,
    )?;
    let content = String::from_utf8(output).map_err(|_| "Invalid Pi session output")?;
    Ok(serde_json::json!({ "runId": run, "content": content }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_session_resolves_only_the_planner_or_current_serial_origin() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let uuid = || Uuid::new_v4().to_string();
        let mut state = Snapshot {
            run_id: uuid(),
            ..Default::default()
        };
        let create = |dir: PathBuf, id: &str| {
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join(format!("test_{id}.jsonl"));
            fs::write(&file, b"fixture").unwrap();
            file
        };
        assert!(main_session_file(&root, &state).unwrap().is_none());
        let planner = create(
            root.join("planner-sessions").join(&state.run_id),
            &state.run_id,
        );
        assert_eq!(
            main_session_file(&root, &state).unwrap().unwrap().0,
            planner
        );
        state.plan_type = Some("serial".into());
        state.graph.nodes.push(Node {
            isolated_workspace: None,
            id: "task".into(),
            task: "go".into(),
        });
        let session = uuid();
        let execution = |session: &str| {
            serde_json::from_value::<Execution>(serde_json::json!({
                "id": uuid(), "sessionId": session, "node": "task", "revision": 1, "attempt": 1,
                "worktree": "", "before": "", "status": "completed", "startedAt": 1
            }))
            .unwrap()
        };
        let origin = execution(&session);
        let serial = create(root.join("sessions").join(&origin.id), &session);
        let abandoned = execution(&uuid());
        state.superseded_execution_ids.push(abandoned.id.clone());
        state.executions = vec![origin, execution(&session), abandoned];
        assert_eq!(main_session_file(&root, &state).unwrap().unwrap().0, serial);
        fs::remove_file(serial).unwrap();
        assert!(main_session_file(&root, &state).unwrap().is_none()); // never substitute the Planner
    }
}

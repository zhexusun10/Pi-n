//! The writer can be a different Run from both the draft binding and the wake target.
//! Resolve only registered IDs in the original project, never paths supplied by a message.
use super::*;
use crate::{native::host_path, path_safety::real_child_path, workspace_symlinks::is_link};

pub(super) fn include_authors(
    reader: &crate::store::Store,
    db: &Connection,
    root: &Path,
    project: &str,
    runs: &mut std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let mut registered = db
        .prepare("SELECT 1 FROM hooks JOIN file_hooks USING(id) WHERE project=?1 AND id=?2")
        .map_err(|e| e.to_string())?;
    for (run, repo, prompt) in reader.hook_author_inputs()? {
        if runs.contains_key(&run) {
            continue;
        }
        // The request may itself quote a different Hook. Only inspect the
        // generated guide, including older slash drafts with no summary.
        let guide = prompt
            .rsplit_once("\n\n---\n\n")
            .map_or(prompt.as_str(), |(_, tail)| tail);
        if !guide.contains("PI_N_LOCAL_DATA") {
            continue;
        }
        let Some(path) = guide.lines().find_map(|line| {
            line.strip_prefix("hook.json：")
                .or_else(|| line.strip_prefix("hook.json: "))
        }) else {
            continue;
        };
        let path = Path::new(path.trim());
        let Some(id) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
        else {
            continue;
        };
        if !registered
            .exists(params![project, id])
            .map_err(|e| e.to_string())?
            || path != host_path(&hook_directory(root, project, id)?.join("hook.json"))
            || crate::path_identity::path_key(Path::new(&repo)) != project
        {
            continue;
        }
        runs.insert(run, "Ambient Hook".into());
    }
    Ok(())
}

pub(in crate::server) fn list(body: &Value, service: &Arc<Service>) -> Result<Value, String> {
    let repository: String = argument(body, "repository")?;
    let ids: Vec<String> = argument(body, "hookIds")?;
    let root = service_data_root(service)?;
    if !root.join("ambient-hooks.sqlite").exists() {
        return Ok(json!([]));
    }
    let db = open_database(&root, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let project = crate::path_identity::path_key(Path::new(&repository));
    let mut registered = db
        .prepare(
            "SELECT s.name, CASE WHEN s.paused=1 THEN 'paused'
                WHEN s.status IN ('invalid','finished') THEN s.status
                WHEN f.active_definition IS NOT NULL THEN s.status END, s.error
         FROM hooks h JOIN file_hooks f USING(id) LEFT JOIN hook_state s USING(id)
         WHERE h.project=?1 AND h.id=?2",
        )
        .map_err(|e| e.to_string())?;
    // Newest claims first, including quiet decisions. Never return event payloads,
    // script output or the worker instance identifier. Older receipts have no date.
    let mut activity = db
        .prepare(
            "SELECT d.received_at, d.status, r.run_id,
                CASE WHEN json_valid(d.body) THEN substr(json_extract(d.body,'$.type'),1,96) END,
                CASE WHEN d.status='failed' THEN substr(d.error,1,256) END
         FROM deliveries d LEFT JOIN hook_runs r ON d.status='submitted'
            AND r.project=?1 AND r.run_id=d.run_id
         WHERE d.hook=?2 ORDER BY d.received_at DESC,d.rowid DESC LIMIT 6",
        )
        .map_err(|e| e.to_string())?;
    let mut groups = Vec::new();
    // Bound work even if a script installs dependencies or creates a large directory tree.
    const MAX_HOOKS: usize = 32;
    let mut remaining = 512;
    for id in ids.iter().take(MAX_HOOKS) {
        let Some((name, status, error)) = registered
            .query_row(params![project, id], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .optional()
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        let dir = hook_directory(&root, &project, id)?;
        let mut files = Vec::new();
        let manifest = dir.join("hook.json");
        let has_manifest = real_child_path(&root, &manifest, true)?.is_some();
        if has_manifest {
            files.push(host_path(&manifest));
        }
        let scripts = dir.join("scripts");
        let mut truncated = false;
        if real_child_path(&root, &scripts, false)?.is_some() {
            let start = files.len();
            truncated = collect_scripts(scripts, &mut files, &mut remaining)?;
            files[start..].sort();
        }
        let status = match status.as_deref() {
            Some(state @ ("paused" | "finished")) => state,
            _ if !has_manifest => "inactive",
            Some(value @ ("invalid" | "degraded" | "active")) => value,
            _ => "pending",
        };
        let recent = activity.query_map(params![project, id], |row| {
            let status: String = row.get(1)?;
            // SQLite json_valid accepts some strings that aren't UTF-8. A damaged
            // historical label must not hide all other activity or Hook cards.
            let event = row.get_ref(3)?.as_str().ok();
            let mut item = json!({"at":row.get::<_, Option<i64>>(0)?, "status":receipt_status(&status),
                "runId":row.get::<_, Option<String>>(2)?, "event":event});
            if let Some(error) = row.get::<_, Option<String>>(4)? {
                item["error"] = json!(delivery_error(&error));
            }
            Ok(item)
        }).and_then(|rows| rows.collect::<Result<Vec<_>, _>>()).map_err(|e| e.to_string())?;
        let runtime = if matches!(status, "active" | "degraded") {
            listeners::observations(&dir)
        } else {
            Vec::new()
        };
        groups.push(
            json!({"directory":host_path(&dir), "files":files, "truncated":truncated,
                "checkCommand":check::command(id)?,
                "listenerRuntime": runtime,
            "id":id, "name":name, "status":status, "activity":recent,
            "error":error.filter(|_| matches!(status,"invalid" | "degraded"))}),
        );
    }
    if ids.len() > MAX_HOOKS {
        if let Some(last) = groups.last_mut() {
            last["truncated"] = json!(true);
        }
    }
    Ok(Value::Array(groups))
}

pub(in crate::server) fn set_paused(body: &Value, service: &Arc<Service>) -> Result<Value, String> {
    let repository: String = argument(body, "repository")?;
    let id: String = argument(body, "hookId")?;
    let paused: bool = argument(body, "paused")?;
    let project = crate::path_identity::path_key(Path::new(&repository));
    let root = service_data_root(service)?;
    let mut db = database(&root)?;
    // Serialize invalidation with listener publication, but never wait for the
    // watcher to observe a pause before rejecting new claims.
    let _edit = listeners::edit_guard()?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let changed = tx
        .execute(
            "INSERT INTO hook_state(id, paused)
             SELECT id, ?3 FROM hooks JOIN file_hooks USING(id) WHERE project=?1 AND id=?2
             ON CONFLICT(id) DO UPDATE SET paused=excluded.paused,status=NULL,error=NULL
             WHERE hook_state.status IS NOT 'finished' AND hook_state.paused<>excluded.paused",
            params![project, id, paused],
        )
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        let registered = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM hooks JOIN file_hooks USING(id) WHERE project=?1 AND id=?2)",
            params![project, id], |row| row.get::<_, bool>(0),
        ).map_err(|e| e.to_string())?;
        if !registered {
            return Err("Hook unavailable in this project".into());
        }
        if completion::finished(&tx, &id).map_err(|e| e.to_string())? {
            return Err("This Hook has finished. Create a new Hook to run it again.".into());
        }
        return Ok(json!({"paused":paused}));
    }
    // Resume only requests revalidation. It must never expose an old receiver,
    // even if pause and resume are coalesced into a single watcher batch.
    tx.execute(
        "UPDATE file_hooks SET active_definition=NULL WHERE id=?1",
        [&id],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    changes::subscription(&root, &id, None);
    changes::pause_changed(&root, &id);
    sse::notify_hook_activity(&id);
    Ok(json!({"paused":paused}))
}

fn collect_scripts(
    dir: PathBuf,
    files: &mut Vec<PathBuf>,
    remaining: &mut usize,
) -> Result<bool, String> {
    let mut stack = vec![dir];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            if *remaining == 0 {
                return Ok(true);
            }
            *remaining -= 1;
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.')
                || matches!(
                    name,
                    "__pycache__" | "node_modules" | "connection.json" | STATUS_FILE
                )
            {
                continue;
            }
            // DirEntry::metadata does not follow links. Exclude Windows junctions too.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                stack.push(entry.path());
            } else if metadata.is_file() {
                files.push(host_path(&entry.path()));
            }
        }
    }
    Ok(false)
}

//! File-authored hooks. The receiver owns credentials and listener lifetimes.
use super::*;
use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime},
};

struct FileHook {
    id: String,
    project: String,
    repository: String,
    token: String,
}

#[derive(PartialEq)]
struct Version {
    json: String,
    listener: Option<(SystemTime, u64)>,
}

enum Seen {
    Active(Version),
    Failed(Option<Version>, String, Instant),
}

fn write_status(root: &Path, directory: &Path, status: Value) -> Result<(), String> {
    let path = directory.join("connection.json");
    crate::path_safety::real_child_path(root, &path, true)?;
    let mut bytes = serde_json::to_vec_pretty(&status).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    crate::path_safety::write_file_no_follow(&path, &bytes)
}

fn activate(
    db: &Connection,
    service: &Arc<Service>,
    root: &Path,
    port: u16,
    hook: &FileHook,
    directory: &Path,
    active: &ActiveHook,
    version: &Version,
) -> Result<(), String> {
    let definition = &active.definition;
    let models = definition.model_catalog()?;
    validate_binding(definition, &active.repository, service, models.as_ref())?;
    let url = format!("http://127.0.0.1:{port}/ambient/{}/events", hook.id);
    let _edit = listeners::edit_guard()?;
    // A managed listener can post immediately after spawn. Publish its validated
    // definition first so that its initial event already has an active target.
    db.execute(
        "UPDATE file_hooks SET active_definition=?1 WHERE id=?2",
        params![version.json, hook.id],
    )
    .map_err(|e| e.to_string())?;
    listeners::apply(
        root,
        directory,
        &active.repository,
        &definition.source,
        &url,
        &hook.token,
    )?;
    if let Some(target) = &definition.target_run_id {
        db.execute(
            "INSERT OR IGNORE INTO hook_runs VALUES (?1,?2,?3)",
            params![
                crate::path_identity::path_key(Path::new(&active.repository)),
                target,
                definition.name
            ],
        )
        .map_err(|e| e.to_string())?;
        sse::notify_hook_runs_changed();
    }
    write_status(
        root,
        directory,
        json!({
            "status":"active", "url":url, "token":hook.token, "projectPath":active.repository,
            "definitionPath":crate::native::host_path(&directory.join("hook.json"))
        }),
    )
}

fn deactivate(db: &Connection, root: &Path, hook: &FileHook, dir: &Path) -> Result<(), String> {
    let _edit = listeners::edit_guard()?;
    db.execute(
        "UPDATE file_hooks SET active_definition=NULL WHERE id=?1",
        [&hook.id],
    )
    .map_err(|e| e.to_string())?;
    listeners::apply(root, dir, &hook.repository, &Source::External, "", "")
}

fn sync_one(
    db: &Connection,
    service: &Arc<Service>,
    root: &Path,
    port: u16,
    hook: &FileHook,
    seen: &mut HashMap<String, Seen>,
) -> Result<(), String> {
    let dir = hook_directory(root, &hook.project, &hook.id)?;
    let candidate = || -> Result<Option<(ActiveHook, Version)>, String> {
        if crate::path_safety::real_child_path(root, &dir.join("hook.json"), true)?.is_none() {
            return Ok(None);
        }
        let definition = read_definition(root, &dir)?;
        let listener = match &definition.source {
            Source::External => None,
            Source::Managed { script, .. } => {
                let path = listeners::script_path(&dir, script)?;
                let metadata = fs::metadata(path).map_err(|e| e.to_string())?;
                Some((
                    metadata.modified().map_err(|e| e.to_string())?,
                    metadata.len(),
                ))
            }
        };
        let active = ActiveHook {
            repository: definition.repository(&hook.repository, root)?,
            definition,
        };
        let version = Version {
            json: serde_json::to_string(&active).map_err(|e| e.to_string())?,
            listener,
        };
        Ok(Some((active, version)))
    };
    let previous = seen.get(&hook.id);
    let (failed_version, error) = match candidate() {
        Ok(None) => {
            if seen.remove(&hook.id).is_some() || dir.join("connection.json").is_file() {
                deactivate(db, root, hook, &dir)?;
                if let Some(path) =
                    crate::path_safety::real_child_path(root, &dir.join("connection.json"), true)?
                {
                    fs::remove_file(path).map_err(|e| e.to_string())?;
                }
            }
            return Ok(());
        }
        Ok(Some((active, version))) => {
            match previous {
                Some(Seen::Active(last)) if last == &version => return Ok(()),
                Some(Seen::Failed(Some(last), _, time))
                    if last == &version && time.elapsed() < Duration::from_secs(30) =>
                {
                    return Ok(())
                }
                _ => {}
            }
            match activate(db, service, root, port, hook, &dir, &active, &version) {
                Ok(()) => {
                    seen.insert(hook.id.clone(), Seen::Active(version));
                    return Ok(());
                }
                Err(error) => (Some(version), error),
            }
        }
        Err(error) => {
            if matches!(previous, Some(Seen::Failed(None,last,_)) if *last == error) {
                return Ok(());
            }
            (None, error)
        }
    };
    deactivate(db, root, hook, &dir)?;
    write_status(root, &dir, json!({"status":"invalid","error":error}))?;
    seen.insert(
        hook.id.clone(),
        Seen::Failed(failed_version, error, Instant::now()),
    );
    Ok(())
}

fn scan(
    service: &Arc<Service>,
    root: &Path,
    port: u16,
    seen: &mut HashMap<String, Seen>,
) -> Result<(), String> {
    if !root.join("ambient-hooks.sqlite").is_file() {
        return Ok(());
    }
    let db = database(root)?;
    let hooks = {
        let mut query = db.prepare("SELECT h.id,h.project,h.repository,h.token FROM hooks h JOIN file_hooks f ON f.id=h.id")
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map([], |row| {
                Ok(FileHook {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    repository: row.get(2)?,
                    token: row.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    for hook in hooks {
        if let Err(error) = sync_one(&db, service, root, port, &hook, seen) {
            eprintln!("Cannot synchronize Hook {}: {error}", hook.id);
        }
    }
    Ok(())
}

pub(in crate::server) fn watch(
    service: &Arc<Service>,
    root: &Path,
    port: u16,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    if root.join("ambient-hooks.sqlite").is_file() {
        database(root)?
            .execute("UPDATE file_hooks SET active_definition=NULL", [])
            .map_err(|e| e.to_string())?;
    }
    let service = Arc::downgrade(service);
    let root = root.to_owned();
    thread::Builder::new()
        .name("ambient-hook-files".into())
        .spawn(move || {
            let mut seen = HashMap::new();
            while !stop.load(Ordering::Acquire) {
                let Some(service) = service.upgrade() else {
                    break;
                };
                if let Err(error) = scan(&service, &root, port, &mut seen) {
                    eprintln!("Cannot scan project hooks: {error}");
                }
                thread::sleep(Duration::from_millis(750));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

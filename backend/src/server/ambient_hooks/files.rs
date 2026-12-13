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
    current: Option<String>,
    seen: Option<Seen>,
    manifest: Option<(SystemTime, u64, Definition)>,
}

impl FileHook {
    fn definition(&mut self, file: &Path, notified: bool) -> Result<Definition, String> {
        let metadata = fs::metadata(file).map_err(|e| e.to_string())?;
        let Ok(modified) = metadata.modified() else {
            self.manifest = None;
            return read_definition(file, &metadata, self.current.as_deref());
        };
        // A native notification wins over a matching stamp (coarse timestamp
        // resolution and same-size atomic replacements are both common).
        if !notified {
            if let Some((time, size, definition)) = &self.manifest {
                if (*time, *size) == (modified, metadata.len()) {
                    return Ok(definition.clone());
                }
            }
        }
        self.manifest = None;
        let definition = read_definition(file, &metadata, self.current.as_deref())?;
        self.manifest = Some((modified, metadata.len(), definition.clone()));
        Ok(definition)
    }
}

#[derive(PartialEq)]
struct Version {
    json: String,
    listeners: HashMap<PathBuf, (SystemTime, u64, git2::Oid)>,
}

enum Seen {
    // A deleted manifest cancels even a turn still crossing from events.sqlite.
    Missing,
    Paused,
    // The previous sidecar left work for this registration. A missing file on
    // the very first scan must cancel it even if connection.json is also gone.
    Pending,
    Active(Version, bool),
    Failed(Option<Version>, String, Instant),
}

const RECEIVER_FILES: [&str; 2] = [STATUS_FILE, "connection.json"];

fn missing_status(dir: &Path) -> bool {
    RECEIVER_FILES.iter().any(|file| !dir.join(file).is_file())
}

// Show the fallback even if only a program can supply the message. This is
// not a promise to wake a Run. Legacy script-only hooks have no wake route.
fn default_target(def: &Definition, current: Option<&str>) -> Option<&'static str> {
    if def.dynamic_prompt.is_none() && def.handler().is_none() {
        return None;
    }
    Some(match def.target_run_id.as_deref() {
        Some(id) if Some(id) == current => "current",
        Some(_) => "existing",
        None if matches!(def.mode, Some(Mode::Compile)) => "new-compile",
        None => "new-direct",
    })
}

// Publish a bounded projection for the UI. Never read back connection.json or
// trust an agent-editable file to report activation or delivery outcomes.
fn record_status(
    db: &Connection,
    id: &str,
    name: Option<&str>,
    status: &str,
    error: Option<&str>,
) -> Result<(), String> {
    db.execute(
        "INSERT INTO hook_state(id,name,status,error) VALUES(?1,substr(?2,1,160),?3,substr(?4,1,512))
         ON CONFLICT(id) DO UPDATE SET name=coalesce(excluded.name,name),status=excluded.status,error=excluded.error",
        params![id, name, status, error],
    ).map_err(|e| e.to_string())?;
    sse::notify_hook_activity(id);
    Ok(())
}

fn write_invalid(
    db: &Connection,
    hook: &FileHook,
    root: &Path,
    directory: &Path,
    error: &str,
) -> Result<(), String> {
    record_status(db, &hook.id, None, "invalid", Some(error))?;
    write_status(
        root,
        directory,
        json!({"status":"invalid", "error":error}),
        None,
    )
}

fn write_status(
    root: &Path,
    directory: &Path,
    connection: Value,
    target: Option<&str>,
) -> Result<(), String> {
    // File tools return the whole file to the author. Publish a separate,
    // allowlisted receipt, not the sender's connection details with fields removed.
    let mut public = json!({"status":connection["status"]});
    if let Some(target) = target {
        public["defaultTarget"] = json!(target);
    }
    if let Some(error) = connection.get("error") {
        public["error"] = error.clone();
    }
    for (name, value) in [("connection.json", connection), (STATUS_FILE, public)] {
        let path = directory.join(name);
        crate::path_safety::real_child_path(root, &path, true)?;
        let mut bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        crate::path_safety::write_file_no_follow(&path, &bytes)?;
    }
    Ok(())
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
    prepare_directory(root, directory)?;
    let models = definition.model_catalog()?;
    validate_binding(definition, &active.repository, service, models.as_ref())?;
    let url = format!("http://127.0.0.1:{port}/ambient/{}/events", hook.id);
    let _edit = listeners::edit_guard()?;
    listeners::stop(directory)?;
    // A managed listener can post immediately after spawn. Publish its validated
    // definition first so that its initial event already has an active target.
    db.execute(
        "UPDATE file_hooks SET active_definition=?1 WHERE id=?2",
        params![version.json, hook.id],
    )
    .map_err(|e| e.to_string())?;
    let subscription = matches!(definition.source, Source::Internal {}).then(|| {
        (
            active.repository.as_str(),
            version.json.as_str(),
            internal::needs_log(definition),
        )
    });
    changes::subscription(root, &hook.id, subscription);
    listeners::start_group(
        root,
        directory,
        Arc::downgrade(service),
        &hook.id,
        active,
        &url,
        &hook.token,
    )?;
    // A conditional Hook may never touch its proposed target. Do not move it
    // into the sidebar Hook group before the first positive decision.
    if let Some(target) = definition
        .target_run_id
        .as_ref()
        .filter(|_| definition.condition.is_none() && definition.handler().is_none())
    {
        definition.record_target(db, &active.repository, target)?;
    }
    // Script-only Hooks also have a writer, even when no Run will ever wake.
    sse::notify_hook_runs_changed();
    Ok(())
}

fn publish_status(
    db: &Connection,
    root: &Path,
    port: u16,
    hook: &FileHook,
    directory: &Path,
    active: &ActiveHook,
    missing_trigger: bool,
) -> Result<(), String> {
    let mut status = json!({"status":"active", "projectPath":active.repository,
        "definitionPath":crate::native::host_path(&directory.join("hook.json"))});
    if missing_trigger {
        // A pre-script failure is data for a prompt, not a veto on the wake.
        status["status"] = json!("degraded");
        status["error"] = json!("Missing triggerScript; dynamicPrompt will still be sent");
    }
    if active.definition.accepts_external() {
        status["url"] = json!(format!(
            "http://127.0.0.1:{port}/ambient/{}/events",
            hook.id
        ));
        status["token"] = json!(hook.token);
    }
    let error = status["error"].as_str().map(str::to_owned);
    write_status(
        root,
        directory,
        status,
        default_target(&active.definition, hook.current.as_deref()),
    )?;
    record_status(
        db,
        &hook.id,
        Some(&active.definition.name),
        if missing_trigger { "degraded" } else { "active" },
        error.as_deref(),
    )
}

fn deactivate(db: &Connection, hook: &FileHook, dir: &Path, deleted: bool) -> Result<(), String> {
    let _edit = listeners::edit_guard()?;
    listeners::stop(dir)?;
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE file_hooks SET active_definition=NULL WHERE id=?1",
        [&hook.id],
    )
    .map_err(|e| e.to_string())?;
    if deleted {
        tx.execute("DELETE FROM internal_pending WHERE hook=?1", [&hook.id])
            .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

fn sync_one(
    db: &Connection,
    service: &Arc<Service>,
    root: &Path,
    port: u16,
    hook: &mut FileHook,
    watches: &mut changes::Watches,
    work: &changes::Batch,
) -> Result<(), String> {
    let dir = hook_directory(root, &hook.project, &hook.id)?;
    let replaced = work.replaced.contains(&hook.id);
    let notified =
        replaced || work.all || !watches.available() || work.manifests.contains(&hook.id);
    let paused = db
        .prepare_cached("SELECT 1 FROM hook_state WHERE id=?1 AND paused=1")
        .and_then(|mut stmt| stmt.exists([&hook.id]))
        .map_err(|e| e.to_string())?;
    if paused {
        watches.manifest(&hook.id, &dir);
        watches.scripts(&hook.id, []);
        if !matches!(hook.seen, Some(Seen::Paused)) || replaced || missing_status(&dir) {
            deactivate(db, hook, &dir, false)?;
            changes::subscription(root, &hook.id, None);
            hook.manifest = None;
            if dir.is_dir() {
                write_status(root, &dir, json!({"status":"paused"}), None)?;
            }
            hook.seen = Some(Seen::Paused);
        }
        return Ok(());
    }
    let candidate = (|| -> Result<Option<(ActiveHook, Version, bool)>, String> {
        watches.manifest(&hook.id, &dir);
        let Some(file) = crate::path_safety::real_child_path(root, &dir.join("hook.json"), true)?
        else {
            hook.manifest = None;
            watches.scripts(&hook.id, []);
            return Ok(None);
        };
        let definition = hook.definition(&file, notified).inspect_err(|_| {
            watches.scripts(&hook.id, []);
        })?;
        let mut listener_scripts: Vec<_> = definition
            .compact
            .iter()
            .flat_map(|plan| plan.listeners.iter())
            .filter_map(|listener| listener.program().script())
            .collect();
        if let Source::Managed { script, .. } = &definition.source {
            listener_scripts.push(script.as_str());
        }
        let handler = definition.handler().and_then(compact::Program::script);
        let condition = match &definition.condition {
            Some(wake::Condition::Script(path)) => Some(path.as_str()),
            _ => None,
        };
        // Named inputs and condition data files are deliberately late-bound: a
        // pre-script may generate the input for the current delivery.
        watches.scripts(
            &hook.id,
            listener_scripts
                .iter()
                .copied()
                .chain(
                    [handler, condition, definition.script_path()]
                        .into_iter()
                        .flatten(),
                )
                .map(|path| dir.join(path)),
        );
        if let Some(path) = handler.filter(|path| !dir.join(path).is_file()) {
            return Err(format!("handler script is not a file: {path}"));
        }
        if let Some(path) = condition.filter(|path| !dir.join(path).is_file()) {
            return Err(format!("condition script is not a file: {path}"));
        }
        let missing_trigger = definition
            .script_path()
            .is_some_and(|path| !dir.join(path).is_file());
        if missing_trigger && definition.dynamic_prompt.is_none() {
            return Err("triggerScript is missing or is not a regular file".into());
        }
        let mut listeners = HashMap::new();
        for script in listener_scripts {
            let path = listeners::script_path(&dir, script)?;
            let metadata = fs::metadata(&path).map_err(|e| e.to_string())?;
            let modified = metadata.modified().map_err(|e| e.to_string())?;
            let len = metadata.len();
            let cached = match &hook.seen {
                Some(Seen::Active(version, _)) if !notified && !work.scripts.contains(&hook.id) => {
                    version
                        .listeners
                        .get(&path)
                        .copied()
                        .filter(|(time, size, _)| (*time, *size) == (modified, len))
                }
                _ => None,
            };
            let stamp = match cached {
                Some(stamp) => stamp,
                None => (
                    modified,
                    len,
                    git2::Oid::hash_file(git2::ObjectType::Blob, crate::native::host_path(&path))
                        .map_err(|e| e.to_string())?,
                ),
            };
            listeners.insert(path, stamp);
        }
        let repository = definition
            .repository(&hook.repository, root)
            .inspect_err(|_| {
                // A removable project can come back without a manifest change.
                watches.fallback.insert(hook.id.clone());
            })?;
        let active = ActiveHook {
            repository,
            definition,
        };
        let version = Version {
            json: serde_json::to_string(&active).map_err(|e| e.to_string())?,
            listeners,
        };
        Ok(Some((active, version, missing_trigger)))
    })();
    let previous = hook.seen.as_ref();
    let (failed_version, error) = match candidate {
        Ok(None) => {
            if !matches!(hook.seen, None | Some(Seen::Missing))
                || RECEIVER_FILES.iter().any(|f| dir.join(f).is_file())
            {
                deactivate(db, hook, &dir, true)?;
                changes::subscription(root, &hook.id, None);
                record_status(db, &hook.id, None, "inactive", None)?;
                for file in RECEIVER_FILES {
                    if let Some(path) =
                        crate::path_safety::real_child_path(root, &dir.join(file), true)?
                    {
                        fs::remove_file(path).map_err(|e| e.to_string())?;
                    }
                }
            }
            hook.seen = Some(Seen::Missing);
            return Ok(());
        }
        Ok(Some((active, version, missing))) => {
            match previous {
                Some(Seen::Active(last, was_missing)) if last == &version && !replaced => {
                    if *was_missing != missing || missing_status(&dir) {
                        publish_status(db, root, port, hook, &dir, &active, missing)?;
                        hook.seen = Some(Seen::Active(version, missing));
                    }
                    return Ok(());
                }
                Some(Seen::Failed(Some(last), error, time))
                    if last == &version
                        && !replaced
                        && !work.manifests.contains(&hook.id)
                        && !work.scripts.contains(&hook.id)
                        && time.elapsed() < RECONCILE =>
                {
                    if missing_status(&dir) {
                        write_invalid(db, hook, root, &dir, error)?;
                    }
                    return Ok(());
                }
                _ => {}
            }
            match activate(db, service, root, port, hook, &dir, &active, &version)
                .and_then(|_| publish_status(db, root, port, hook, &dir, &active, missing))
            {
                Ok(()) => {
                    if previous.is_some() || matches!(active.definition.source, Source::Internal {})
                    {
                        changes::pending(root);
                    }
                    hook.seen = Some(Seen::Active(version, missing));
                    return Ok(());
                }
                Err(error) => (Some(version), error),
            }
        }
        Err(error) => {
            if matches!(previous, Some(Seen::Failed(None,last,_)) if *last == error) {
                if missing_status(&dir) {
                    write_invalid(db, hook, root, &dir, &error)?;
                }
                return Ok(());
            }
            (None, error)
        }
    };
    deactivate(db, hook, &dir, false)?;
    changes::subscription(root, &hook.id, None);
    // Never leave the old Active cache behind if publishing the error fails.
    hook.seen = Some(Seen::Failed(failed_version, error.clone(), Instant::now()));
    write_invalid(db, hook, root, &dir, &error)?;
    Ok(())
}

#[derive(Default)]
struct Registry {
    hooks: HashMap<String, FileHook>,
    last_row: i64,
}

impl Registry {
    // Registrations are append-only. Editing/deleting hook.json changes the active
    // definition, not its registration. Only fetch new rows on draft creation.
    fn refresh(&mut self, db: &Connection) -> Result<(), String> {
        let mut query = db
            .prepare_cached(
                "SELECT f.rowid,h.id,h.project,h.repository,h.token,
                        EXISTS(SELECT 1 FROM internal_pending p WHERE p.hook=f.id), h.editor
                 FROM file_hooks f JOIN hooks h ON h.id=f.id WHERE f.rowid>?1 ORDER BY f.rowid",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = query.query([self.last_row]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id: String = row.get(1).map_err(|e| e.to_string())?;
            self.hooks.entry(id.clone()).or_insert(FileHook {
                id,
                project: row.get(2).map_err(|e| e.to_string())?,
                repository: row.get(3).map_err(|e| e.to_string())?,
                token: row.get(4).map_err(|e| e.to_string())?,
                current: row
                    .get::<_, String>(6)
                    .map_err(|e| e.to_string())?
                    .strip_prefix("current:")
                    .map(str::to_owned),
                seen: row
                    .get::<_, bool>(5)
                    .map_err(|e| e.to_string())?
                    .then_some(Seen::Pending),
                manifest: None,
            });
            self.last_row = row.get(0).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

const RECONCILE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_secs(1);

struct Schedule {
    reconcile: Instant,
    poll: Instant,
    drain: Option<Instant>,
}

impl Schedule {
    fn next(
        &mut self,
        inbox: &changes::Inbox,
        watches: Option<&changes::Watches>,
    ) -> (changes::Batch, bool) {
        let deadline = self
            .drain
            .unwrap_or(self.reconcile)
            .min(self.reconcile)
            .min(self.poll);
        let mut work = inbox.take(deadline.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        if now >= self.poll {
            self.poll = now + POLL;
            if let Some(watches) = watches {
                work.ids.extend(watches.fallback.iter().cloned());
            }
        }
        // A periodic sweep can use cached manifests. On a native overflow or
        // directory replacement, rebuild subscriptions and distrust the cache.
        let reconcile = work.all || now >= self.reconcile;
        if reconcile {
            self.reconcile = now + RECONCILE;
        }
        work.drain |= reconcile || self.drain.is_some_and(|until| now >= until);
        (work, reconcile)
    }
}

pub(in crate::server) fn watch(
    service: &Arc<Service>,
    root: &Path,
    port: u16,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let outbox = crate::store::Store::open_outbox(&root.join("events.sqlite"))?;
    // Before accepting input, resolve only provisional turns left by a crash.
    // Live scheduling still owns the normal settlement barrier.
    internal::recover(&outbox, root)?;
    let mut db = if root.join("ambient-hooks.sqlite").is_file() {
        let db = initialize_database(root)?;
        db.execute(
            "UPDATE file_hooks SET active_definition=NULL WHERE active_definition IS NOT NULL",
            [],
        )
        .map_err(|e| e.to_string())?;
        Some(db)
    } else {
        None
    };
    let inbox = changes::Inbox::register(root);
    let service = Arc::downgrade(service);
    let root = root.to_owned();
    thread::Builder::new()
        .name("ambient-hook-files".into())
        .spawn(move || {
            let mut registry = Registry::default();
            let mut watches = None;
            let mut schedule = Schedule {
                reconcile: Instant::now(),
                poll: Instant::now(),
                drain: None,
            };
            while !stop.load(Ordering::Acquire) {
                let (mut work, reconcile) = schedule.next(&inbox, watches.as_ref());
                if stop.load(Ordering::Acquire) || service.strong_count() == 0 {
                    break;
                }
                if !work.drain && work.ids.is_empty() {
                    continue;
                }
                let Some(service) = service.upgrade() else {
                    break;
                };
                if db.is_none() {
                    if !root.join("ambient-hooks.sqlite").is_file() {
                        continue;
                    }
                    match initialize_database(&root) {
                        Ok(connection) => db = Some(connection),
                        Err(e) => {
                            eprintln!("Cannot open Hook database: {e}");
                            schedule.reconcile = Instant::now() + POLL;
                            continue;
                        }
                    }
                }
                let db = db.as_ref().unwrap();
                if reconcile || work.ids.iter().any(|id| !registry.hooks.contains_key(id)) {
                    if let Err(e) = registry.refresh(db) {
                        eprintln!("Cannot load Hook registrations: {e}");
                        schedule.reconcile = Instant::now() + POLL;
                        schedule.drain = None;
                        continue;
                    }
                }
                if work.all || (reconcile && watches.as_ref().is_some_and(|w| !w.available())) {
                    watches = None;
                }
                let watches =
                    watches.get_or_insert_with(|| changes::Watches::new(&root, inbox.clone()));
                if reconcile {
                    work.ids.extend(registry.hooks.keys().cloned());
                }
                for id in &work.ids {
                    let Some(hook) = registry.hooks.get_mut(id) else {
                        continue;
                    };
                    if let Err(e) = sync_one(db, &service, &root, port, hook, watches, &work) {
                        eprintln!("Cannot synchronize Hook {id}: {e}");
                        watches.fallback.insert(id.clone());
                    }
                }
                // On startup reconcile files before consuming the durable backlog.
                // Afterwards, enqueue signals and busy retries don't touch any files.
                if work.drain {
                    let retained = |id: &str| {
                        // Only an observed deletion cancels delivery. A registration
                        // not yet reconciled must not lose an admitted turn.
                        registry.hooks.get(id).is_none_or(|h| !matches!(h.seen, Some(Seen::Missing)))
                    };
                    schedule.drain = match internal::drain(db, &service, &root, &outbox, retained) {
                        Ok(false) => match outbox.next_outbox_retry() {
                            Ok(delay) => delay.map(|delay| Instant::now() + delay),
                            Err(e) => {
                                eprintln!("Cannot read Hook retry schedule: {e}");
                                Some(Instant::now() + POLL)
                            }
                        },
                        Ok(true) => Some(Instant::now() + Duration::from_millis(250)),
                        Err(e) => {
                            eprintln!("Cannot drain internal Hooks: {e}");
                            Some(Instant::now() + Duration::from_secs(1))
                        }
                    };
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_watch_public_status_distinguishes_default_route_from_draft_binding() {
        let id = Uuid::new_v4().to_string();
        let classify = |body: Value| {
            let def = compact::parse(body.to_string().as_bytes(), Some(&id)).unwrap();
            default_target(&def, Some(&id))
        };
        assert_eq!(
            classify(json!({"on":"x", "handler":"a.js"})),
            Some("new-direct")
        );
        assert_eq!(
            classify(json!({"on":"x", "handler":"a.js", "target":"current"})),
            Some("current")
        );
        assert_eq!(
            classify(json!({"name":"legacy","wakeEvent":"x","triggerScript":"a.js"})),
            None
        );
        assert_eq!(
            classify(json!({"on":"x", "handler":"a.js", "prompt":"go"})),
            Some("new-direct")
        );
        assert_eq!(
            classify(json!({"on":"x", "target":"current", "prompt":"go"})),
            Some("current")
        );
        assert_eq!(
            classify(json!({"on":"x", "target":{"run":id}, "prompt":"go"})),
            Some("current")
        );
        assert_eq!(
            classify(json!({"on":"x", "target":Uuid::new_v4().to_string(), "prompt":"go"})),
            Some("existing")
        );
        assert_eq!(
            classify(json!({"on":"x", "target":{"mode":"compile"}, "prompt":"go"})),
            Some("new-compile")
        );
    }

    #[test]
    fn ambient_watch_migrates_and_loads_only_new_registrations() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(database(root).is_err());
        let path = root.join("ambient-hooks.sqlite");
        assert!(!path.exists());
        Connection::open(path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE file_hooks (id TEXT PRIMARY KEY, active_definition TEXT);
             INSERT INTO file_hooks(id) VALUES('old');",
            )
            .unwrap();
        let db = initialize_database(root).unwrap();
        db.execute(
            "INSERT INTO hooks VALUES ('old','project','repo','token','',NULL)",
            [],
        )
        .unwrap();
        let mut registry = Registry::default();
        registry.refresh(&db).unwrap();
        assert_eq!(registry.hooks["old"].token, "token");
        let cursor = registry.last_row;
        db.execute_batch(
            "INSERT INTO hooks VALUES ('new','project','repo','token2','',NULL);
                          INSERT INTO file_hooks(id) VALUES('new');",
        )
        .unwrap();
        registry.refresh(&db).unwrap();
        assert_eq!(registry.hooks.len(), 2);
        assert!(registry.last_row > cursor);
        assert_eq!(registry.hooks["new"].token, "token2");
        // Prove neither the hot path nor a second initialization replays setup DDL.
        db.execute("DROP INDEX internal_subscriptions", []).unwrap();
        for connection in [database(root).unwrap(), initialize_database(root).unwrap()] {
            assert_eq!(
                connection
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE name='internal_subscriptions'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    fn ambient_watch_native_save_bypasses_unchanged_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("hook.json");
        let mut hook = FileHook {
            id: "draft".into(),
            project: String::new(),
            repository: String::new(),
            token: String::new(),
            current: None,
            seen: None,
            manifest: None,
        };
        let manifest = |name: &str| {
            json!({"name":name,"wakeEvent":"build","matchFields":{},"dynamicPrompt":"report"})
                .to_string()
        };
        fs::write(&file, manifest("old")).unwrap();
        assert_eq!(hook.definition(&file, false).unwrap().name, "old");
        let time = fs::metadata(&file).unwrap().modified().unwrap();
        crate::path_safety::write_file_no_follow(&file, manifest("new").as_bytes()).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(hook.definition(&file, false).unwrap().name, "old");
        assert_eq!(hook.definition(&file, true).unwrap().name, "new");
        fs::write(&file, manifest("changed-length")).unwrap();
        assert_eq!(
            hook.definition(&file, false).unwrap().name,
            "changed-length"
        );
    }

    #[test]
    fn ambient_watch_restores_pending_only_for_unchanged_available_hooks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let projects = tempfile::tempdir().unwrap();
        let service = Arc::new(Service {
            runtime: Mutex::new(Runtime::open_lazy(&root).unwrap()),
            driving: AtomicBool::new(false),
            drive_signal: (Mutex::new(0), Condvar::new()),
            planning: AtomicBool::new(false),
            extension: root.join("unused"),
        });
        let db = initialize_database(&root).unwrap();
        // Model a restart: the queue was committed, but no worker claimed it.
        let seed = |name: &str, count: usize| {
            let repo = projects.path().join(name);
            fs::create_dir(&repo).unwrap();
            let draft = draft(&json!({"repository":repo}), &service).unwrap();
            let manifest = PathBuf::from(draft["definitionPath"].as_str().unwrap());
            let dir = manifest.parent().unwrap();
            let id = dir.file_name().unwrap().to_str().unwrap().to_owned();
            fs::write(
                dir.join("scripts/log.cjs"),
                "require('fs').appendFileSync('log','x')",
            )
            .unwrap();
            let body = json!({"name":name,"source":{"type":"internal"},"wakeEvent":internal::EVENT,
                "triggerScript":"scripts/log.cjs"});
            fs::write(&manifest, body.to_string()).unwrap();
            let definition: Definition = serde_json::from_value(body).unwrap();
            let repository = definition
                .repository(repo.to_str().unwrap(), &root)
                .unwrap();
            let version = serde_json::to_string(&ActiveHook {
                repository,
                definition,
            })
            .unwrap();
            for n in 0..count {
                let event = format!("turn:{name}:{n}");
                let data = json!({"id":event,"type":internal::EVENT,"payload":{"runId":name,"status":"completed"}});
                db.execute(
                    "INSERT INTO internal_pending VALUES(?1,?2,?3,?4,'[]')",
                    params![id, event, version, data.to_string()],
                )
                .unwrap();
            }
            (id, repo, manifest)
        };
        let (offline, repo, _) = seed("offline", 1);
        // More than a full page is unavailable. Ready rows must not starve.
        let (blocked, absent, _) = seed("blocked", 32);
        let (deleted, _, removed) = seed("deleted", 1);
        let (edited, _, changed) = seed("edited", 1);
        let (ready, _, _) = seed("ready", 1);
        let detached = projects.path().join("detached");
        fs::rename(&repo, &detached).unwrap();
        fs::rename(absent, projects.path().join("other")).unwrap();
        fs::remove_file(removed).unwrap();
        fs::write(
            changed,
            json!({"name":"edited","wakeEvent":"different","triggerScript":"scripts/log.cjs"})
                .to_string(),
        )
        .unwrap();
        let pending = |id: &str| {
            db.query_row(
                "SELECT COUNT(*) FROM internal_pending WHERE hook=?1",
                [id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        let completed = |id: &str| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM deliveries WHERE hook=?1 AND status='completed')",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        };
        let wait = |id: &str| {
            let deadline = Instant::now() + Duration::from_secs(6);
            while !completed(id) {
                assert!(Instant::now() < deadline, "no delivery for {id}");
                thread::sleep(Duration::from_millis(20));
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        watch(&service, &root, 1234, stop.clone()).unwrap();
        wait(&ready);
        assert_eq!((pending(&offline), pending(&blocked)), (1, 32));
        assert_eq!((pending(&deleted), pending(&edited)), (0, 0));
        assert!(!completed(&deleted) && !completed(&edited));
        fs::rename(detached, &repo).unwrap();
        wait(&offline);
        assert_eq!(pending(&offline), 0);
        assert_eq!(fs::read_to_string(repo.join("log")).unwrap(), "x");
        assert_eq!(pending(&blocked), 32);
        stop.store(true, Ordering::Release);
        changes::pending(&root);
    }

    #[test]
    fn ambient_watch_queue_and_busy_retries_do_not_rescan() {
        let inbox = changes::Inbox::default();
        let later = Instant::now() + RECONCILE;
        let mut schedule = Schedule {
            reconcile: later,
            poll: later,
            drain: Some(Instant::now()),
        };
        let (work, full) = schedule.next(&inbox, None);
        assert!(work.drain && !full && work.ids.is_empty());
        schedule.drain = None;
        schedule.poll = Instant::now();
        let (work, full) = schedule.next(&inbox, None);
        assert!(!work.drain && !full && work.ids.is_empty());
        schedule.reconcile = Instant::now();
        let (work, full) = schedule.next(&inbox, None);
        assert!(work.drain && full && !work.all);
    }
}

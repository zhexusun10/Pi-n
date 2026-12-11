//! Project-owned event definitions. Only the receiver turns event data into Pi input.
use super::*;
mod listeners;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    Direct,
    Compile,
}

impl Mode {
    fn route(self) -> &'static str {
        match self {
            Self::Direct => "serial",
            Self::Compile => "graph",
        }
    }
}

fn optional_mode<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Mode>, D::Error> {
    match Option::<String>::deserialize(input)?
        .as_deref()
        .map(str::trim)
    {
        None | Some("") => Ok(None),
        Some(mode) => Mode::deserialize(serde::de::value::StrDeserializer::new(mode)).map(Some),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Definition {
    name: String,
    wake_event: String,
    match_fields: Map<String, Value>,
    dynamic_prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    actions: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_mode",
        skip_serializing_if = "Option::is_none"
    )]
    mode: Option<Mode>,
    /// None creates a fresh Run on each matching delivery.
    target_run_id: Option<String>,
    #[serde(default)]
    source: Source,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Source {
    #[default]
    External,
    Managed {
        program: String,
        script: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HookEvent {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    payload: Map<String, Value>,
}

impl Definition {
    fn validate(&self) -> Result<(), String> {
        if [&self.name, &self.wake_event, &self.dynamic_prompt]
            .iter()
            .any(|field| field.trim().is_empty())
        {
            return Err("Name, wake event and dynamic prompt are required".into());
        }
        if serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > 32 * 1024 {
            return Err("Hook definition exceeds 32 KiB".into());
        }
        render(&self.dynamic_prompt, |_| Ok(String::new()))?;
        render(self.actions.as_deref().unwrap_or_default(), |_| {
            Ok(String::new())
        })?;
        Ok(())
    }

    fn prompt(
        &self,
        hook_id: &str,
        directory: &Path,
        event: &HookEvent,
    ) -> Result<Option<String>, String> {
        if event.kind != self.wake_event
            || !self
                .match_fields
                .iter()
                .all(|(key, value)| event.payload.get(key) == Some(value))
        {
            return Ok(None);
        }
        let lookup = |field: &str| {
            if field == "hook.dir" {
                return Ok(crate::native::host_path(directory)
                    .to_string_lossy()
                    .into_owned());
            }
            let path = field
                .strip_prefix("payload.")
                .ok_or("Expected a payload field")?;
            let mut components = path.split('.');
            let mut item = event.payload.get(components.next().unwrap_or_default());
            for key in components {
                item = item.and_then(|value| value.get(key));
            }
            item.map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            })
            .ok_or_else(|| format!("Missing payload field: {path}"))
        };
        let task = render(&self.dynamic_prompt, lookup)?;
        let actions = render(self.actions.as_deref().unwrap_or_default(), lookup)?;
        Ok(Some(
            json!({
                "schemaVersion": 1, "hook": {"id": hook_id, "name": self.name, "directory": crate::native::host_path(directory)},
                "event": {"id": event.id, "type": event.kind, "payload": event.payload},
                "task": task, "actions": actions
            })
            .to_string(),
        ))
    }
}

fn render(
    template: &str,
    mut lookup: impl FnMut(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut rest = template;
    let mut output = String::new();
    while let Some((before, tail)) = rest.split_once("{{") {
        output.push_str(before);
        let (field, after) = tail
            .split_once("}}")
            .ok_or("Unclosed payload placeholder")?;
        let field = field.trim();
        if field != "hook.dir"
            && !field
                .strip_prefix("payload.")
                .is_some_and(|path| path.split('.').all(|key| !key.trim().is_empty()))
        {
            return Err("Expected {{hook.dir}} or {{payload.field}}".into());
        }
        let value = lookup(field)?;
        if output.len() + value.len() > 128 * 1024 {
            return Err("Expanded Hook prompt exceeds 128 KiB".into());
        }
        output.push_str(&value);
        rest = after;
    }
    if output.len() + rest.len() > 128 * 1024 {
        return Err("Expanded Hook prompt exceeds 128 KiB".into());
    }
    output.push_str(rest);
    Ok(output)
}

const PORT_FILE: &str = "ambient-hook-port";

pub(super) fn publish_port(root: &Path, port: u16) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
    writeln!(file, "{port}").map_err(|e| e.to_string())?;
    file.persist(root.join(PORT_FILE))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn database(root: &Path) -> Result<Connection, String> {
    let path = root.join("ambient-hooks.sqlite");
    crate::path_safety::real_child_path(root, &path, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| e.to_string())?;
    }
    let db = Connection::open(path).map_err(|e| e.to_string())?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS hooks (
      id TEXT PRIMARY KEY, project TEXT NOT NULL, repository TEXT NOT NULL,
      token TEXT NOT NULL, editor TEXT NOT NULL, definition TEXT
    );
    CREATE TABLE IF NOT EXISTS authoring_contexts (id TEXT PRIMARY KEY, catalog TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS deliveries (hook TEXT NOT NULL, event TEXT NOT NULL, body TEXT NOT NULL, run_id TEXT NOT NULL, status TEXT NOT NULL, error TEXT, PRIMARY KEY(hook,event));
    CREATE INDEX IF NOT EXISTS deliveries_by_run ON deliveries(run_id);
    CREATE TABLE IF NOT EXISTS hook_runs (
      project TEXT NOT NULL, run_id TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY(project,run_id)
    );").map_err(|e| e.to_string())?;
    Ok(db)
}

fn hook_directory(root: &Path, project: &str, id: &str) -> Result<PathBuf, String> {
    let id = Uuid::parse_str(id).map_err(|e| e.to_string())?;
    let key = git2::Oid::hash_object(git2::ObjectType::Blob, project.as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(root
        .join("ambient-hooks")
        .join(key.to_string())
        .join(id.to_string()))
}

fn prepare_directory(root: &Path, directory: &Path) -> Result<(), String> {
    let scripts = directory.join("scripts");
    crate::path_safety::real_child_path(root, &scripts, false)?;
    fs::create_dir_all(&scripts).map_err(|e| e.to_string())?;
    crate::path_safety::real_child_path(root, &scripts, false)?;
    Ok(())
}

fn script_destination(directory: &Path, script: &str) -> Result<PathBuf, String> {
    crate::environment::safe_relative(script)?;
    let relative = Path::new(script);
    if !relative.starts_with("scripts") || relative == Path::new("scripts") {
        return Err("Expected a file under scripts/".into());
    }
    Ok(directory.join(relative))
}

fn write_definition(root: &Path, dir: &Path, definition: &mut Definition) -> Result<(), String> {
    // Older manifests stored mode even when the target already determined it.
    if definition.target_run_id.is_some() {
        definition.mode = None;
    }
    prepare_directory(root, dir)?;
    let file = dir.join("hook.json");
    crate::path_safety::real_child_path(root, &file, true)?;
    let mut bytes = serde_json::to_vec_pretty(definition).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    crate::path_safety::write_file_no_follow(&file, &bytes)
}

fn read_definition(root: &Path, directory: &Path) -> Result<Definition, String> {
    let file = crate::path_safety::real_child_path(root, &directory.join("hook.json"), true)?
        .ok_or("Hook definition has not been saved")?;
    let bytes = fs::read(file).map_err(|e| e.to_string())?;
    let definition: Definition =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid hook.json: {e}"))?;
    definition.validate()?;
    Ok(definition)
}

fn target_mode(repository: &str, state: &Snapshot) -> Result<Mode, String> {
    if !state
        .config
        .as_ref()
        .is_some_and(|c| same_repository_binding(repository, &c.repository))
    {
        return Err("Target conversation belongs to a different project".into());
    }
    match state.plan_type.as_deref() {
        Some("serial") => Ok(Mode::Direct),
        Some("graph") => Ok(Mode::Compile),
        _ => Err("Target conversation has no execution mode".into()),
    }
}

#[derive(Deserialize, Serialize)]
struct NamedProject {
    name: String,
    path: String,
}

#[derive(Deserialize, Serialize)]
struct AuthoringCatalog {
    repository: String,
    projects: Vec<NamedProject>,
}

fn check_data_location(root: &Path, repo: &Path) -> Result<(), String> {
    if !repo.is_absolute() || !repo.is_dir() {
        return Err("Select a project directory".into());
    }
    if root
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(repo.canonicalize().map_err(|e| e.to_string())?)
    {
        return Err("Configure a pi-n data directory outside this project".into());
    }
    Ok(())
}

// The frontend owns the sidebar's project names. Retain the binding on the
// sidecar so a Direct conversation can select an owner without receiving paths.
pub(super) fn authoring_context(body: &Value, service: &Arc<Service>) -> Result<Value, String> {
    let mut catalog: AuthoringCatalog =
        serde_json::from_value(body.clone()).map_err(|e| e.to_string())?;
    let root = service_data_root(service)?;
    check_data_location(&root, Path::new(&catalog.repository))?;
    for project in &mut catalog.projects {
        if Path::new(&project.name).is_absolute() || project.name.trim().is_empty() {
            project.name = Path::new(&project.path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
        }
    }
    let data = serde_json::to_string(&catalog).map_err(|e| e.to_string())?;
    let context_id = git2::Oid::hash_object(git2::ObjectType::Blob, data.as_bytes())
        .map_err(|e| e.to_string())?
        .to_string();
    let port = bound_server_port_value().ok_or("Receiver is not running")?;
    publish_port(&root, port)?;
    database(&root)?
        .execute(
            "INSERT OR IGNORE INTO authoring_contexts VALUES (?1,?2)",
            params![context_id, data],
        )
        .map_err(|e| e.to_string())?;
    let names: Vec<_> = catalog.projects.iter().map(|p| &p.name).collect();
    Ok(
        json!({"contextId":context_id, "projects":names, "portFile":crate::native::host_path(&root.join(PORT_FILE)), "prepareUrl":format!("http://127.0.0.1:{port}/api/prepare_ambient_hook")}),
    )
}

fn resolve_repository(body: &Value, root: &Path) -> Result<String, String> {
    if body.get("contextId").is_none() {
        return argument(body, "repository");
    }
    if body.get("repository").is_some() {
        return Err("Specify a project name or an explicit directory".into());
    }
    let context: String = argument(body, "contextId")?;
    let catalog: String = database(root)?
        .query_row(
            "SELECT catalog FROM authoring_contexts WHERE id=?1",
            [context],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("Unknown Hook authoring context")?;
    let catalog: AuthoringCatalog = serde_json::from_str(&catalog).map_err(|e| e.to_string())?;
    if body.get("project").is_none() {
        return Ok(catalog.repository);
    }
    let name: String = argument(body, "project")?;
    let mut matches = catalog
        .projects
        .iter()
        .filter(|project| project.name.trim().eq_ignore_ascii_case(name.trim()));
    let project = matches
        .next()
        .ok_or("Unknown target project; specify an existing project name or its directory")?;
    if matches.any(|other| !same_repository_binding(&other.path, &project.path)) {
        return Err(
            "Multiple projects have that name; specify which directory the user intends".into(),
        );
    }
    Ok(project.path.clone())
}

pub(super) fn prepare(body: &Value, service: &Arc<Service>) -> Result<Value, String> {
    let root = service_data_root(service)?;
    let repository = resolve_repository(body, &root)?;
    let repo = Path::new(&repository);
    check_data_location(&root, repo)?;
    let project = crate::path_identity::path_key(repo);
    let id = Uuid::new_v4().to_string();
    let editor = Uuid::new_v4().simple().to_string();
    let port = bound_server_port_value().ok_or("Receiver is not running")?;
    let directory = hook_directory(&root, &project, &id)?;
    prepare_directory(&root, &directory)?;
    let db = database(&root)?;
    publish_port(&root, port)?;
    db.execute(
        "INSERT INTO hooks(id,project,repository,token,editor) VALUES (?1,?2,?3,?4,?5)",
        params![
            id,
            project,
            repository,
            Uuid::new_v4().simple().to_string(),
            editor
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(
        json!({"url":format!("http://127.0.0.1:{port}/ambient/{id}/definition"), "editor":editor,"definitionPath":crate::native::host_path(&directory.join("hook.json")), "directory":crate::native::host_path(&directory), "portFile":crate::native::host_path(&root.join(PORT_FILE))}),
    )
}

fn save(
    db: &mut Connection,
    id: &str,
    repository: &str,
    definition: &mut Definition,
    directory: &Path,
    service: &Arc<Service>,
) -> Result<(), String> {
    definition.validate()?;
    if let Some(target) = &definition.target_run_id {
        target_mode(repository, &history(target.clone(), service)?)?;
    }
    let root = service_data_root(service)?;
    listeners::validate_source(&root, directory, &definition.source)?;
    let project = crate::path_identity::path_key(Path::new(repository));
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute("UPDATE hooks SET definition=NULL WHERE id=?1", [id])
        .map_err(|e| e.to_string())?;
    if let Some(target) = &definition.target_run_id {
        tx.execute(
            "INSERT OR IGNORE INTO hook_runs VALUES (?1,?2,?3)",
            params![project, target, definition.name],
        )
        .map_err(|e| e.to_string())?;
    }
    write_definition(&root, directory, definition)?;
    tx.commit().map_err(|e| e.to_string())?;
    sse::notify_hook_runs_changed();
    Ok(())
}

pub(super) fn runs(body: &Value, service: &Arc<Service>) -> Result<Value, String> {
    let repository: String = argument(body, "repository")?;
    let root = service_data_root(service)?;
    if !root.join("ambient-hooks.sqlite").exists() {
        return Ok(json!([]));
    }
    let db = database(&root)?;
    let project = crate::path_identity::path_key(Path::new(&repository));
    let mut query = db
        .prepare("SELECT run_id, name FROM hook_runs WHERE project=?1")
        .map_err(|e| e.to_string())?;
    let rows = query
        .query_map([project], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let reader = crate::store::Store::open_reader(&root.join("events.sqlite"))?;
    let mut result = Vec::new();
    for row in rows {
        let (id, name) = row.map_err(|e| e.to_string())?;
        if reader.contains_run(&id)? && !reader.run_was_deleted(&id)? {
            result.push(json!({"runId":id, "name":name}));
        }
    }
    Ok(json!(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_hook_matches_and_renders_once() {
        let definition: Definition = serde_json::from_value(json!({
            "name":"CI", "wakeEvent":"build", "matchFields":{"success":false}, "mode":"direct",
            "dynamicPrompt":"Analyze {{payload.build.branch}}", "actions":"Summarize"
        }))
        .unwrap();
        let mut event: HookEvent = serde_json::from_value(json!({
            "id":"delivery-1", "type":"build", "payload":{"success":true, "build":{"branch":"{{payload.secret}}"}}
        })).unwrap();
        assert!(definition
            .prompt("hook", Path::new("/data/hook"), &event)
            .unwrap()
            .is_none());
        event.payload.insert("success".into(), json!(false));
        let prompt: Value = serde_json::from_str(
            &definition
                .prompt("hook", Path::new("/data/hook"), &event)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(prompt["task"], "Analyze {{payload.secret}}");
        assert_eq!(prompt["event"]["id"], "delivery-1");
    }

    #[test]
    fn project_hook_accepts_blank_options_and_preserves_the_event_prompt_shape() {
        let mut manifest = json!({
            "name":"CI", "wakeEvent":"build", "matchFields":{}, "dynamicPrompt":"Explain the failure"
        });
        let event = HookEvent {
            id: "one".into(),
            kind: "build".into(),
            payload: Map::new(),
        };
        for value in [None, Some(Value::Null), Some(json!("")), Some(json!("  "))] {
            if let Some(value) = value {
                manifest["mode"] = value.clone();
                manifest["actions"] = value;
            }
            let definition: Definition = serde_json::from_value(manifest.clone()).unwrap();
            definition.validate().unwrap();
            assert!(definition.mode.is_none());
            let prompt = definition
                .prompt("ci", Path::new("ci"), &event)
                .unwrap()
                .unwrap();
            let prompt: Value = serde_json::from_str(&prompt).unwrap();
            assert_eq!(prompt["task"], "Explain the failure");
            assert_eq!(prompt["actions"].as_str().unwrap().trim(), "");
        }
        manifest["mode"] = json!("unknown");
        assert!(serde_json::from_value::<Definition>(manifest).is_err());
    }
    #[cfg(all(unix, feature = "fixture"))]
    #[test]
    fn project_hook_launches_direct_and_revises_the_same_compile_run() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = crate::fixture::repository(tmp.path()).unwrap();
        let root = tmp.path().join("data");
        let script = tmp.path().join("pi.sh");
        fs::write(&script, r#"set -e
if test -n "$PI_N_GRAPH_PATH"; then
  cat >/dev/null
  printf '%s' '{"originalGoal":"Build","nodes":[{"id":"work","task":"Report"}],"edges":[]}' > "$PI_N_GRAPH_PATH"
else
  node -e 'const task = JSON.parse(require("fs").readFileSync(0, "utf8")); require("child_process").execFileSync(process.execPath, [task.actions]);'
fi
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Done"}]}}'
"#).unwrap();
        let runtime = Runtime::open(&root).unwrap();
        let config: Config = serde_json::from_value(json!({
            "repository": repository, "model":"mock/model", "piCommand":"/bin/sh",
            "piArgs":[script], "autoApprove":false, "postTaskReview":false
        }))
        .unwrap();
        runtime.save_default_config(&config).unwrap();
        let service = Arc::new(Service {
            runtime: Mutex::new(runtime),
            driving: AtomicBool::new(false),
            drive_signal: (Mutex::new(0), Condvar::new()),
            planning: AtomicBool::new(false),
            extension: root.join("unused"),
        });
        for route in ["graph", "serial"] {
            let mut manifest = json!({
                "name":"Build","wakeEvent":"build","matchFields":{},
                "dynamicPrompt":"Inspect","actions":"{{hook.dir}}/scripts/check.cjs"
            });
            if route == "graph" {
                manifest["mode"] = json!("compile");
            }
            let mut definition: Definition = serde_json::from_value(manifest).unwrap();
            let id = Uuid::new_v4().to_string();
            let repo = repository.to_str().unwrap();
            let directory = hook_directory(&root, repo, &id).unwrap();
            prepare_directory(&root, &directory).unwrap();
            let helper = directory.join("scripts/check.cjs");
            fs::write(
                &helper,
                "require('fs').writeFileSync(require('path').join(__dirname,'called'), 'ok')",
            )
            .unwrap();
            let event = HookEvent {
                id: "delivery".into(),
                kind: "build".into(),
                payload: Map::new(),
            };
            let prompt = definition.prompt(&id, &directory, &event).unwrap().unwrap();
            deliver(&service, repo, &definition, &id, prompt).unwrap();
            let state = history(id.clone(), &service).unwrap();
            assert_eq!(state.plan_type.as_deref(), Some(route));
            assert_eq!(state.run_id, id);
            if route == "graph" {
                assert!(!state.approved);
                definition.target_run_id = Some(id.clone());
                definition.mode = None;
                deliver(&service, repo, &definition, &id, "Revise".into()).unwrap();
                let revision = history(id.clone(), &service).unwrap();
                assert_ne!(state.planning_id, revision.planning_id);
                assert_eq!(revision.run_id, id);
            } else {
                let direct = service_for_run(&service, &id, false).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while direct.driving.load(Ordering::Acquire) {
                    assert!(std::time::Instant::now() < deadline);
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                assert!(!snapshot(&direct).unwrap().executions.is_empty());
                assert_eq!(
                    fs::read_to_string(directory.join("scripts/called")).unwrap(),
                    "ok"
                );
            }
        }
    }
}

struct WorkerSlot;
static WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl WorkerSlot {
    fn acquire() -> Option<Self> {
        let occupied = WORKERS.fetch_add(1, Ordering::AcqRel);
        let slot = Self;
        (occupied < 8).then_some(slot)
    }
}
impl Drop for WorkerSlot {
    fn drop(&mut self) {
        WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn deliver(
    service: &Arc<Service>,
    repo: &str,
    definition: &Definition,
    run: &str,
    prompt: String,
) -> Result<(), String> {
    let new_run = definition.target_run_id.is_none();
    let target = service_for_run(service, run, new_run)?;
    let (mode, config) = if new_run {
        let mut config = bootstrap_projection(&target, true, false, false)?.config;
        config.repository = repo.to_owned();
        (definition.mode.unwrap_or(Mode::Direct), config)
    } else {
        let state = snapshot(&target)?;
        let mode = target_mode(repo, &state)?;
        match mode {
            Mode::Direct => {
                // The normal intervention endpoint resolves a live task to steer under the Run lock.
                let receipt = control_with_request_id(
                    "intervene".into(),
                    Some("task".into()),
                    Some(prompt),
                    Some(run.into()),
                    None,
                    None,
                    Some(Uuid::new_v4().to_string()),
                    &target,
                )?;
                let queued = receipt.events.last().is_some_and(|event| {
                    matches!(event.kind, EventKind::NodeMessaged { queued: true, .. })
                });
                if receipt.paused && !queued {
                    control_with_request_id(
                        "resume_after_intervention".into(),
                        None,
                        None,
                        Some(run.into()),
                        None,
                        None,
                        None,
                        &target,
                    )?;
                }
                return Ok(());
            }
            Mode::Compile if target.planning.load(Ordering::SeqCst) => {
                let request_id = Uuid::new_v4().to_string();
                match control_with_request_id(
                    "steer_planner".into(),
                    None,
                    Some(prompt.clone()),
                    Some(run.into()),
                    None,
                    None,
                    Some(request_id.clone()),
                    &target,
                ) {
                    Ok(receipt) => {
                        for event in receipt.events.iter().rev() {
                            if let EventKind::PlannerSteerStatus {
                                request_id: id,
                                status,
                                error,
                                ..
                            } = &event.kind
                            {
                                if *id == request_id && status == "failed" {
                                    return Err(error
                                        .clone()
                                        .unwrap_or_else(|| "Planner steer failed".into()));
                                }
                            }
                        }
                        return Ok(());
                    }
                    // A Planner may have finished since the first check. Start the revision
                    // only for explicit pre-acceptance failures, as the composer does.
                    Err(error)
                        if error.contains("no longer accepting messages")
                            || error.contains("No active Planner") => {}
                    Err(error) => return Err(error),
                }
            }
            Mode::Compile => {}
        }
        (mode, state.config.ok_or("Target project unavailable")?)
    };
    plan_goal_internal_with_started(
        prompt,
        config,
        Some(mode.route()),
        None,
        definition.target_run_id.clone(),
        &target,
        false,
        |run_id| {
            if new_run {
                if let Err(error) = composer::rename(
                    &json!({"runId": run_id, "title": definition.name, "detail": "metadata"}),
                    &target,
                ) {
                    eprintln!("Cannot title Hook conversation: {error}");
                }
            }
            sse::notify_hook_runs_changed();
        },
        |_| {},
        |_| {},
    )
    .map(|_| ())
    .map_err(|(error, _)| error)
}

type HttpFailure = (u16, String);
fn internal(error: impl std::fmt::Display) -> HttpFailure {
    (500, error.to_string())
}

fn receive(
    mut db: Connection,
    service: &Arc<Service>,
    id: String,
    repository: String,
    definition: Definition,
    directory: &Path,
    body: Value,
) -> Result<(u16, Value), HttpFailure> {
    let event: HookEvent =
        serde_json::from_value(body.clone()).map_err(|e| (400, e.to_string()))?;
    if event.id.trim().is_empty() || event.id.len() > 256 {
        return Err((400, "Invalid event id".into()));
    }
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(internal)?;
    let encoded = body.to_string();
    let receipt: Option<(String, String, String, Option<String>)> = tx
        .query_row(
            "SELECT body,run_id,status,error FROM deliveries WHERE hook=?1 AND event=?2",
            params![id, event.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    // A previous sidecar may have handed off the event before it stopped.
    // Preserve an uncertain receipt instead of executing the event a second time.
    if let Some((original, run, status, error)) = receipt {
        if original != encoded {
            return Err((409, "Event id reused with different content".into()));
        }
        let status = if status == api_transport::instance() {
            "accepted"
        } else if Uuid::parse_str(&status).is_ok() {
            "unknown"
        } else {
            &status
        };
        return Ok((200, json!({"status":status,"runId":run,"error":error})));
    }
    let Some(prompt) = definition
        .prompt(&id, directory, &event)
        .map_err(|e| (400, e))?
    else {
        return Ok((200, json!({"status":"ignored"})));
    };
    let slot = WorkerSlot::acquire().ok_or((429, "Hook workers are busy".into()))?;
    let run = definition
        .target_run_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    tx.execute(
        "INSERT INTO deliveries(hook,event,body,run_id,status) VALUES (?1,?2,?3,?4,?5)",
        params![id, event.id, encoded, run, api_transport::instance()],
    )
    .map_err(internal)?;
    tx.execute(
        "INSERT OR IGNORE INTO hook_runs VALUES (?1,?2,?3)",
        params![
            crate::path_identity::path_key(Path::new(&repository)),
            run,
            definition.name
        ],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    let result = json!({"status":"accepted", "runId":run});
    let service = service.clone();
    let event_id = event.id;
    let hook = id.clone();
    let delivery = event_id.clone();
    let root = service_data_root(&service).map_err(internal)?;
    let spawned = thread::Builder::new()
        .name("ambient-hook".into())
        .spawn(move || {
            let _slot = slot;
            let error = deliver(&service, &repository, &definition, &run, prompt).err();
            let status = if error.is_some() {
                "failed"
            } else {
                "submitted"
            };
            if let Err(e) = db.execute(
                "UPDATE deliveries SET status=?1,error=?2 WHERE hook=?3 AND event=?4",
                params![status, error, hook, delivery],
            ) {
                eprintln!("Cannot finalize Hook receipt: {e}");
            }
            sse::notify_hook_runs_changed();
        });
    if let Err(e) = spawned {
        database(&root)
            .map_err(internal)?
            .execute(
                "DELETE FROM deliveries WHERE hook=?1 AND event=?2",
                params![id, event_id],
            )
            .map_err(internal)?;
        return Err(internal(e));
    }
    Ok((202, result))
}

pub(super) fn handle(
    mut request: tiny_http::Request,
    path: &str,
    service: &Arc<Service>,
    port: u16,
) {
    let result = (|| -> Result<(u16, Value), HttpFailure> {
        if request.method() != &tiny_http::Method::Post
            || !request.headers().iter().any(|h| {
                h.field.equiv("Content-Type")
                    && h.value
                        .as_str()
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("application/json")
            })
        {
            return Err((415, "JSON POST required".into()));
        }
        if !request
            .remote_addr()
            .is_some_and(|addr| addr.ip().is_loopback())
            || request.headers().iter().any(|h| h.field.equiv("Origin"))
        {
            return Err((403, "Local scripts only".into()));
        }
        let (id, op) = path.split_once('/').ok_or((404, "Unknown hook".into()))?;
        if Uuid::parse_str(id).is_err() || !matches!(op, "events" | "definition" | "file") {
            return Err((404, "Unknown hook".into()));
        }
        let mut auth = request
            .headers()
            .iter()
            .filter(|h| h.field.equiv("Authorization"));
        let token = auth
            .next()
            .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
            .ok_or((403, "Invalid hook token".into()))?;
        if auth.next().is_some() {
            return Err((403, "Invalid hook token".into()));
        }
        let root = service_data_root(service).map_err(internal)?;
        if !root.join("ambient-hooks.sqlite").is_file() {
            return Err((403, "Invalid hook token".into()));
        }
        let mut db = database(&root).map_err(internal)?;
        let query = if op != "events" {
            "SELECT repository,project,token FROM hooks WHERE id=?1 AND editor=?2"
        } else {
            "SELECT repository,project,token FROM hooks WHERE id=?1 AND token=?2"
        };
        let (repo, project, event_token): (String, String, String) = db
            .query_row(query, params![id, token], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
            .map_err(internal)?
            .ok_or((403, "Invalid hook token".into()))?;
        let (_, body) = read_json_request_body(
            request.as_reader(),
            if op == "file" { 1024 * 1024 } else { 64 * 1024 },
        );
        let body = body.map_err(|e| (400, e))?;
        let directory = hook_directory(&root, &project, id).map_err(internal)?;
        if op == "file" {
            let relative: String = argument(&body, "path").map_err(|e| (400, e))?;
            let content: String = argument(&body, "content").map_err(|e| (400, e))?;
            let path = script_destination(&directory, &relative).map_err(|e| (400, e))?;
            let _guard = listeners::edit_guard().map_err(internal)?;
            crate::path_safety::real_child_path(&root, &path, true).map_err(|e| (400, e))?;
            crate::path_safety::write_file_no_follow(&path, content.as_bytes())
                .map_err(internal)?;
            return Ok((200, json!({"path":crate::native::host_path(&path)})));
        }
        if op == "definition" {
            let _guard = listeners::edit_guard().map_err(internal)?;
            let mut definition = serde_json::from_value(body).map_err(|e| (400, e.to_string()))?;
            save(&mut db, id, &repo, &mut definition, &directory, service).map_err(|e| (400, e))?;
            listeners::apply(
                &root,
                &directory,
                &repo,
                &definition.source,
                &format!("http://127.0.0.1:{port}/ambient/{id}/events"),
                &event_token,
            )
            .map_err(internal)?;
            return Ok((
                200,
                json!({"url":format!("http://127.0.0.1:{port}/ambient/{id}/events"),"token":event_token,"definitionPath":crate::native::host_path(&directory.join("hook.json")),"portFile":crate::native::host_path(&root.join(PORT_FILE))}),
            ));
        }
        receive(
            db,
            service,
            id.into(),
            repo,
            read_definition(&root, &directory).map_err(|e| (400, e))?,
            &directory,
            body,
        )
    })();
    let (status, body) = result.unwrap_or_else(|(code, error)| (code, json!({"error":error})));
    respond_closed(
        request,
        status,
        &[
            ("Content-Type", "application/json"),
            ("Cache-Control", "no-store"),
        ],
        body.to_string().as_bytes(),
    );
}

/// Materialize definitions created by the original SQLite-only receiver once.
/// On subsequent starts hook.json is the authority, including local edits.
pub(super) fn restore(root: &Path, port: u16) -> Result<(), String> {
    publish_port(root, port)?;
    let _edit = listeners::edit_guard()?;
    let db = database(root)?;
    let mut query = db
        .prepare("SELECT id,project,repository,token,definition FROM hooks")
        .map_err(|e| e.to_string())?;
    let entries = query
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(query);
    for (id, project, repo, token, legacy) in entries {
        let restore_one = || -> Result<(), String> {
            let dir = hook_directory(root, &project, &id)?;
            let exists =
                crate::path_safety::real_child_path(root, &dir.join("hook.json"), true)?.is_some();
            if let Some(encoded) = legacy {
                if !exists {
                    let mut definition: Definition =
                        serde_json::from_str(&encoded).map_err(|e| e.to_string())?;
                    definition.validate()?;
                    write_definition(root, &dir, &mut definition)?;
                }
                db.execute("UPDATE hooks SET definition=NULL WHERE id=?1", [&id])
                    .map_err(|e| e.to_string())?;
            } else if !exists {
                return Ok(());
            }
            let definition = read_definition(root, &dir)?;
            listeners::apply(
                root,
                &dir,
                &repo,
                &definition.source,
                &format!("http://127.0.0.1:{port}/ambient/{id}/events"),
                &token,
            )
        };
        if let Err(e) = restore_one() {
            eprintln!("Cannot restore Hook {id}: {e}");
        }
    }
    Ok(())
}

pub(super) use listeners::shutdown;

#[cfg(all(
    not(feature = "fixture"),
    any(target_os = "linux", target_os = "macos")
))]
pub(crate) fn run_script_directories(
    root: &Path,
    run_id: &str,
    repository: &str,
) -> Result<Vec<PathBuf>, String> {
    let path = root.join("ambient-hooks.sqlite");
    let Some(path) = crate::path_safety::real_child_path(root, &path, true)? else {
        return Ok(Vec::new());
    };
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let project = crate::path_identity::path_key(Path::new(repository));
    let mut query = db.prepare("SELECT DISTINCT h.id FROM deliveries d JOIN hooks h ON h.id=d.hook WHERE d.run_id=?1 AND h.project=?2").map_err(|e| e.to_string())?;
    let ids = query
        .query_map(params![run_id, project], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut dirs = Vec::new();
    for id in ids {
        let dir = hook_directory(root, &project, &id.map_err(|e| e.to_string())?)?.join("scripts");
        if let Some(real) = crate::path_safety::real_child_path(root, &dir, false)? {
            dirs.push(real);
        }
    }
    Ok(dirs)
}

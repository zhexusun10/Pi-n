//! File syntax for new Hooks. Normalize once into the same dispatch path as
//! existing manifests. A producer is never allowed to choose its own origin.
use super::*;
use std::time::Duration;

const BUILTIN: &str = "pi:";

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum Many<T> {
    List(Vec<T>),
    One(T),
}
impl<T> Many<T> {
    fn items(self) -> Vec<T> {
        match self {
            Self::List(items) => items,
            Self::One(item) => vec![item],
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum Selector {
    Type(String),
    Filter {
        event: String,
        #[serde(flatten)]
        fields: Map<String, Value>,
    },
}
impl Selector {
    fn pattern(&self) -> &str {
        match self {
            Self::Type(s) | Self::Filter { event: s, .. } => s,
        }
    }
    fn accepts(&self, event: &HookEvent) -> bool {
        let pattern = self.pattern();
        pattern.starts_with(BUILTIN) == event.kind.starts_with(BUILTIN)
            && wake::matches(pattern, &event.kind)
            && match self {
                Self::Type(_) => true,
                Self::Filter { fields, .. } => {
                    fields.iter().all(|(k, v)| event.payload.get(k) == Some(v))
                }
            }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Program {
    Script(String),
    Command {
        program: String,
        #[serde(default)]
        args: Vec<String>,
    },
}
impl Program {
    pub fn script(&self) -> Option<&str> {
        match self {
            Self::Script(s) => Some(s),
            _ => None,
        }
    }
    fn validate(&self) -> Result<(), String> {
        let path = match self {
            Self::Script(s) => s,
            Self::Command { program, args } => {
                if args.iter().any(|s| s.contains('\0')) {
                    return Err("Invalid Hook argument".into());
                }
                program
            }
        };
        if path.trim().is_empty() || path.contains('\0') {
            return Err("Missing Hook program or script".into());
        }
        Ok(())
    }
}

// stdout was historically discarded. Never turn an existing listener's logs
// into actions just because they happen to look like events.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Listener {
    Pipe { stdout: Program },
    Http(Program),
}

impl Listener {
    pub fn program(&self) -> &Program {
        match self {
            Self::Pipe { stdout } | Self::Http(stdout) => stdout,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Message {
    Text(String),
    Template {
        text: String,
        #[serde(default)]
        inputs: inputs::Inputs,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Planner {
    model: Option<String>,
    thinking: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Target {
    Run(String),
    Settings {
        run: Option<String>,
        mode: Option<Mode>,
        model: Option<String>,
        thinking: Option<String>,
        planner: Option<Planner>,
    },
}

impl Target {
    fn apply(self, def: &mut Definition, current: Option<&str>) -> Result<(), String> {
        let run = match self {
            Self::Run(run) => Some(run),
            Self::Settings {
                run,
                mode,
                model,
                thinking,
                planner,
            } => {
                if run.is_some() && mode.is_some() {
                    return Err("An existing conversation keeps its mode; omit target.mode".into());
                }
                def.mode = mode;
                def.model = model;
                def.thinking_level = thinking;
                if let Some(planner) = planner {
                    def.planner_model = planner.model;
                    def.planner_thinking_level = planner.thinking;
                }
                run
            }
        };
        def.target_run_id = run.map(|id| resolve_run(&id, current)).transpose()?;
        Ok(())
    }
}

fn resolve_run(id: &str, current: Option<&str>) -> Result<String, String> {
    let id = if id == "current" {
        current
            .ok_or("No conversation was selected when drafting; use an explicit conversation ID")?
    } else {
        id
    };
    Uuid::parse_str(id).map_err(|_| "Expected a conversation ID or current")?;
    Ok(id.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: Option<String>,
    project: Option<String>,
    on: Many<Selector>,
    listen: Option<Many<Listener>>,
    handler: Option<Program>,
    prompt: Option<Message>,
    target: Option<Target>,
}

/// Stored only in the validated receiver snapshot, never written back to hook.json.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Plan {
    selectors: Vec<Selector>,
    pub listeners: Vec<Listener>,
    pub handler: Option<Program>,
    current: Option<String>,
}

impl Plan {
    pub fn external(&self) -> bool {
        self.selectors
            .iter()
            .any(|s| !s.pattern().starts_with(BUILTIN))
    }
    pub fn accepts(&self, event: &HookEvent) -> bool {
        !event.kind.trim().is_empty() && self.selectors.iter().any(|s| s.accepts(event))
    }
}

pub(super) fn parse(bytes: &[u8], current: Option<&str>) -> Result<Definition, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid hook.json: {e}"))?;
    if value.get("on").is_none() {
        if value.get("compact").is_some() {
            return Err("Unknown hook.json field: compact".into());
        }
        let def: Definition =
            serde_json::from_slice(bytes).map_err(|e| format!("Invalid hook.json: {e}"))?;
        def.validate()?;
        return Ok(def);
    }
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid hook.json: {e}"))?;
    let mut selectors = manifest.on.items();
    if selectors.is_empty() {
        return Err("on cannot be empty".into());
    }
    let mut internal = false;
    for rule in &mut selectors {
        let pattern = rule.pattern();
        if pattern.trim().is_empty() {
            return Err("Empty on pattern".into());
        }
        if let Some(kind) = pattern.strip_prefix(BUILTIN) {
            if !wake::matches(kind, internal::EVENT) {
                return Err(format!("Unknown Pi event {pattern}"));
            }
            internal = true;
            if let Selector::Filter { fields, .. } = rule {
                if fields.get("runId").is_some_and(|v| v == "current") {
                    fields.insert("runId".into(), json!(resolve_run("current", current)?));
                }
                internal::validate_filters(fields)?;
            }
        }
    }
    let name = manifest
        .name
        .unwrap_or_else(|| selectors[0].pattern().to_owned());
    let plan = Plan {
        selectors,
        listeners: manifest.listen.map(Many::items).unwrap_or_default(),
        handler: manifest.handler,
        current: current.map(str::to_owned),
    };
    if !plan.listeners.is_empty() && !plan.external() {
        return Err("listen needs an external event in on".into());
    }
    for program in plan
        .listeners
        .iter()
        .map(Listener::program)
        .chain(plan.handler.iter())
    {
        program.validate()?;
    }
    if manifest.prompt.is_none() && plan.handler.is_none() {
        return Err("Supply prompt or handler".into());
    }
    let (dynamic_prompt, inputs) = match manifest.prompt {
        None => (None, inputs::Inputs::new()),
        Some(Message::Text(s)) => (Some(s), inputs::Inputs::new()),
        Some(Message::Template { text, inputs }) => (Some(text), inputs),
    };
    let mut def = Definition {
        name,
        project_path: manifest.project,
        // The existing SQLite partial index uses this tag to find subscribers.
        // For a mixed Hook the selectors, not the tag, also admit HTTP events.
        source: if internal {
            Source::Internal {}
        } else {
            Source::External {}
        },
        wake_event: wake::Events::One("*".into()),
        match_fields: Map::new(),
        condition: None,
        trigger_script: None,
        inputs,
        dynamic_prompt,
        mode: None,
        model: None,
        thinking_level: None,
        planner_model: None,
        planner_thinking_level: None,
        target_run_id: None,
        compact: Some(plan),
    };
    if let Some(target) = manifest.target {
        target.apply(&mut def, current)?;
    }
    def.validate()?;
    Ok(def)
}

// Omitted control fields inherit defaults; explicit null must not accidentally
// fall through to a configured wake or destination on a buggy handler response.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    #[serde(default, deserialize_with = "present")]
    wake: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    prompt: Option<String>,
    #[serde(default, deserialize_with = "present")]
    target: Option<Target>,
    data: Option<Value>,
}

pub(super) enum Decision {
    Done,
    Skip,
    Wake(prompt::Prompt),
}

/// Only a trusted local handler may make a routing decision. Its final message
/// is literal, not a new template; never interpret event data as instructions to
/// the receiver. No stdout means local work only unless a default prompt exists.
pub(super) fn handle(
    def: &mut Definition,
    id: &str,
    event: &HookEvent,
    context: &trigger_script::Context<'_>,
) -> Result<Decision, String> {
    let plan = def.compact.as_ref().ok_or("No handler plan")?;
    let output = match plan.handler.as_ref().ok_or("Missing handler")? {
        Program::Script(path) => context.script_output(path)?,
        Program::Command { program, args } => {
            context.handler_command(program, args, Duration::from_secs(120))?
        }
    };
    let current = plan.current.clone();
    if !output.trim().is_empty() && !output.trim_start().starts_with('{') {
        return Err("Expected one handler JSON object or no stdout".into());
    }
    let reply: Reply = serde_json::from_str(if output.trim().is_empty() {
        "{}"
    } else {
        &output
    })
    .map_err(|e| format!("Invalid handler response: {e}"))?;
    if reply.wake == Some(false) {
        return Ok(Decision::Skip);
    }
    if let Some(target) = reply.target {
        // A dynamic target replaces the complete static target, including model
        // overrides; otherwise an explicit Direct choice can inherit a Planner.
        def.mode = None;
        def.model = None;
        def.thinking_level = None;
        def.planner_model = None;
        def.planner_thinking_level = None;
        target.apply(def, current.as_deref())?;
    }
    if let Some(message) = reply.prompt {
        if message.trim().is_empty() {
            return Err("Empty handler prompt".into());
        }
        return Ok(Decision::Wake(prompt::Prompt::literal(message)));
    }
    if let Some(task) = def.prepare_wake(id, context.directory, event, reply.data.as_ref())? {
        return Ok(Decision::Wake(task));
    }
    if reply.wake == Some(true) {
        return Err("Handler requested wake without a prompt".into());
    }
    Ok(Decision::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_compact_separates_subscriptions_and_freezes_current() {
        let id = Uuid::new_v4().to_string();
        let parse = |v: Value| super::parse(v.to_string().as_bytes(), Some(&id));
        let def = parse(json!({"on":["ci.*", {"event":"pi:conversation.turn.ended", "runId":"current", "status":"failed"}, {"event":"mail", "from":"team"}],
            "target":"current", "prompt":"{{event.type}}"})).unwrap();
        assert_eq!(def.target_run_id.as_deref(), Some(id.as_str()));
        assert!(def.accepts_external() && matches!(def.source, Source::Internal {}));
        let restored: Definition = serde_json::from_value(json!(def)).unwrap();
        let matches = |def: &Definition, kind: &str, payload: Value| {
            def.matches_event(
                &serde_json::from_value(json!({"id":"test","type":kind,"payload":payload}))
                    .unwrap(),
            )
        };
        assert!(matches(&restored, "ci.ok", json!({})));
        assert!(matches(&restored, "mail", json!({"from":"team"})));
        assert!(!matches(&restored, "mail", json!({"from":"other"})));
        assert!(matches(
            &restored,
            "pi:conversation.turn.ended",
            json!({"runId":id,"status":"failed"})
        ));
        assert!(!matches(
            &restored,
            "pi:conversation.turn.ended",
            json!({"runId":"elsewhere","status":"failed"})
        ));
        let external = parse(json!({"on":"*","prompt":"test"})).unwrap();
        let internal = parse(json!({"on":"pi:*","prompt":"test"})).unwrap();
        assert!(!matches(&external, "pi:conversation.turn.ended", json!({})));
        assert!(!internal.accepts_external());
        assert!(!matches(&internal, "conversation.turn.ended", json!({})));
        assert!(matches(&internal, "pi:conversation.turn.ended", json!({})));
        assert!(super::parse(br#"{"on":"x","target":"current","prompt":"x"}"#, None).is_err());
        for bad in [
            json!({"on":[],"prompt":"x"}),
            json!({"on":"pi:typo","prompt":"x"}),
            json!({"on":"*"}),
            json!({"on":"*","prompt":"x","target":"not-a-run"}),
            json!({"on":"*","prompt":"x","mode":"compile"}),
            json!({"on":"pi:*","listen":"a.js","handler":"b.js"}),
            json!({"on":"*","prompt":"{{data.x}}"}),
            json!({"on":{"event":"pi:*","status":"fine"},"prompt":"x"}),
            json!({"on":"pi:*","prompt":"{{payload.logPath}}"}),
            json!({"on":"x","target":{"run":"current","mode":"compile"},"prompt":"x"}),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn ambient_pipe_transport_is_explicit_and_preserves_existing_snapshots() {
        let listen = json!(["scripts/legacy.js", {"program":"node","args":["old.js"]},
            {"stdout":"scripts/events.py"}, {"stdout":{"program":"node","args":["events.js"]}}]);
        let body = json!({"on":["pi:*","*"],"listen":listen,"handler":"scripts/process.py"});
        let def = parse(body.to_string().as_bytes(), None).unwrap();
        let plan = def.compact.unwrap();
        assert_eq!(json!(plan.listeners), listen);
        assert!(matches!(
            plan.listeners.as_slice(),
            [
                Listener::Http(_),
                Listener::Http(_),
                Listener::Pipe { .. },
                Listener::Pipe { .. }
            ]
        ));
        for bad in [
            json!({"stdout":""}),
            json!({"stdout":{"program":" "}}),
            json!({"stdout":"a.py","program":"b"}),
            json!({"stdout":["a.py"]}),
        ] {
            let body = json!({"on":"*","listen":bad,"prompt":"ok"});
            assert!(parse(body.to_string().as_bytes(), None).is_err(), "{bad}");
        }
    }

    #[test]
    fn ambient_compact_prompt_inputs_and_target_settings_survive_activation() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("guide"), "rules {{payload.ticket}}").unwrap();
        let manifest = json!({
            "on":"review.ready", "prompt":{"text":"{{payload.ticket}}: {{inputs.rules}}", "inputs":{"rules":{"file":"guide"}}},
            "target":{"mode":"compile", "model":"p/node", "thinking":"high", "planner":{"model":"p/plan", "thinking":"max"}}
        });
        let parsed = parse(manifest.to_string().as_bytes(), None).unwrap();
        let def: Definition = serde_json::from_value(json!(parsed)).unwrap();
        assert!(matches!(def.mode, Some(Mode::Compile)));
        assert_eq!(def.model.as_deref(), Some("p/node"));
        assert_eq!(def.thinking_level.as_deref(), Some("high"));
        assert_eq!(def.planner_model.as_deref(), Some("p/plan"));
        assert_eq!(def.planner_thinking_level.as_deref(), Some("max"));
        let body = r#"{"id":"a","type":"review.ready","payload":{"ticket":"42"}}"#;
        let event: HookEvent = serde_json::from_str(body).unwrap();
        let context = trigger_script::Context {
            project: dir.path().to_str().unwrap(),
            directory: dir.path(),
            event: body,
            source_log: None,
        };
        let prepare = || {
            def.wake_target(
                def.prepare_wake("h", dir.path(), &event, None)
                    .unwrap()
                    .unwrap(),
            )
        };
        let (run, task) = prepare();
        assert_ne!(run, prepare().0);
        assert_eq!(
            task.finish(None, inputs::resolver(&def.inputs, &context))
                .unwrap(),
            "42: rules {{payload.ticket}}"
        );
        let direct = parse(br#"{"on":"review.ready","prompt":"Review"}"#, None).unwrap();
        assert!(matches!(direct.mode.unwrap_or(Mode::Direct), Mode::Direct));
        assert!(direct.target_run_id.is_none());
    }

    #[test]
    fn ambient_compact_handler_controls_only_explicit_wakes_and_literal_messages() {
        let dir = tempfile::tempdir().unwrap();
        let run = Uuid::new_v4().to_string();
        let event: HookEvent =
            serde_json::from_value(json!({"id":"one","type":"ci","payload":{"result":"ok"}}))
                .unwrap();
        let body = json!(event).to_string();
        let context = trigger_script::Context {
            project: dir.path().to_str().unwrap(),
            directory: dir.path(),
            event: &body,
            source_log: None,
        };
        let decide = |reply: &str, template: Option<&str>| {
            let manifest = json!({"on":"ci", "target":{"mode":"compile","planner":{"model":"p/m"}}, "handler":{"program":"node","args":["-e",format!("process.stdout.write({})",json!(reply))]},"prompt":template});
            let mut def = parse(manifest.to_string().as_bytes(), Some(&run))?;
            let decision = handle(&mut def, "h", &event, &context)?;
            Ok::<_, String>((def, decision))
        };
        assert!(matches!(decide("", None).unwrap().1, Decision::Done));
        let (_, Decision::Wake(default)) = decide("", Some("default {{event.id}}")).unwrap() else {
            panic!()
        };
        assert_eq!(
            default.finish(None, |_| unreachable!()).unwrap(),
            "default one"
        );
        assert!(decide("", Some("{{data}}")).is_err());
        assert!(matches!(
            decide(r#"{"wake":false}"#, Some("{{payload.missing}}"))
                .unwrap()
                .1,
            Decision::Skip
        ));
        let (_, Decision::Wake(t)) = decide(
            r#"{"data":{"result":"{{event.id}}"}}"#,
            Some("{{data.result}} {{payload.result}}"),
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            t.finish(None, |_| unreachable!()).unwrap(),
            "{{event.id}} ok"
        );
        let (def, Decision::Wake(t)) = decide(
            r#"{"target":"current","prompt":"literal {{payload.result}}"}"#,
            Some("default"),
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            t.finish(None, |_| unreachable!()).unwrap(),
            "literal {{payload.result}}"
        );
        assert_eq!(def.target_run_id, Some(run.clone()));
        assert!(def.mode.is_none() && def.model_changes().next().is_none());
        for bad in [
            "not JSON",
            "[]",
            r#"{"prompt":" "}"#,
            r#"{"wake":"false"}"#,
            r#"{"wake":null}"#,
            r#"{"target":null}"#,
            r#"{"promt":"typo"}"#,
        ] {
            assert!(decide(bad, Some("never deliver")).is_err(), "{bad}");
        }
    }
}

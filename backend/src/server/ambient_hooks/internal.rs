//! Project-scoped turn notifications. Observe the settled Run, not individual Pi
//! processes, browser refreshes, tool calls, or a Compile node finishing.
use super::*;
use std::cell::RefCell;

pub(super) const EVENT: &str = "conversation.turn.ended";
pub(super) const PAYLOAD_FIELDS: &[&str] = &["runId", "status"];

pub(super) fn validate_filters(fields: &Map<String, Value>) -> Result<(), String> {
    for (key, value) in fields {
        match (key.as_str(), value.as_str()) {
            ("runId", Some(id)) if !id.trim().is_empty() && id.trim() == id => {}
            ("status", Some("completed" | "failed" | "stopped")) => {}
            ("runId", _) => return Err("runId must be a non-empty conversation ID".into()),
            ("status", _) => return Err("status must be completed, failed or stopped".into()),
            _ => return Err(format!("Unknown {EVENT} field: {key}")),
        }
    }
    Ok(())
}

// Only the receiver supplies process context. It is not part of {{event}} or
// {{payload}} and cannot be overridden by an HTTP sender.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Origin {
    pub lineage: Vec<String>,
    pub source_log: Option<(PathBuf, u64)>,
}

impl Origin {
    fn from_queue(path: &str) -> Result<Self, String> {
        // Older pending deliveries stored just the lineage array.
        if path.starts_with('[') {
            return Ok(Self {
                lineage: serde_json::from_str(path).map_err(|e| e.to_string())?,
                source_log: None,
            });
        }
        serde_json::from_str(path).map_err(|e| e.to_string())
    }
}

// The normal input path commits its own Run event under the Run lock. Bind the
// cause there, not when a (possibly slow) trigger script starts and not by Run
// membership forever. A later human turn in the same Run starts independently.
thread_local! { static DISPATCH: RefCell<Option<(String, Vec<String>)>> = const { RefCell::new(None) }; }

pub(super) fn dispatch<T>(run: &str, path: Vec<String>, send: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            DISPATCH.with(|s| s.take());
        }
    }
    let _reset = Reset;
    if !path.is_empty() {
        DISPATCH.with(|s| s.replace(Some((run.to_owned(), path))));
    }
    send()
}

pub(crate) fn input_committed(root: Option<&Path>, run: &str, kind: &EventKind) {
    if !matches!(
        kind,
        EventKind::PlanningStarted { .. }
            | EventKind::Created { .. }
            | EventKind::NodeMessaged { .. }
            | EventKind::Invalidated { human: true, .. }
            | EventKind::Steered { .. }
            | EventKind::PlannerSteerSubmitted { .. }
            // An existing Compile turn can commit directly as a revision (or
            // abort) without a new PlanningStarted. Keep its wake lineage too.
            | EventKind::GraphRevised { .. }
            | EventKind::PlannerTurnAborted { .. }
    ) {
        return;
    }
    DISPATCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some((owner, path)) = slot.as_ref() else {
            return;
        };
        if owner != run {
            return;
        }
        let Some(root) = root else {
            return;
        };
        let bind = || -> Result<(), String> {
            database(root)?
                .execute(
                    "INSERT OR IGNORE INTO internal_causes(run,path) VALUES(?1,?2)",
                    params![run, json!(path).to_string()],
                )
                .map_err(|e| e.to_string())?;
            Ok(())
        };
        match bind() {
            Ok(()) => *slot = None,
            Err(e) => eprintln!("Cannot bind Hook input: {e}"),
        }
    });
}

fn terminal(state: &Snapshot, planner_stop: bool) -> Option<(i64, &'static str)> {
    // Ignore renames, accounting and teardown when identifying the very same turn.
    let event = state.events.iter().rev().find(|e| {
        matches!(
            e.kind,
            EventKind::Settled
                | EventKind::PublicationCompleted { .. }
                | EventKind::PublicationFailed { .. }
                | EventKind::Finished { .. }
                | EventKind::Failed { .. }
                | EventKind::PlanningFailed { .. }
                | EventKind::PlannerTurnAborted { .. }
                | EventKind::StopRequested
                | EventKind::ExecutionStopRequested { .. }
                | EventKind::Created { .. }
                | EventKind::GraphRevised { .. }
                | EventKind::PlannerReviewFinished { .. }
                | EventKind::ResultExecutionFinished { .. }
                | EventKind::ResultExecutionFailed { .. }
        )
    })?;
    let stopped_direct = state.plan_type.as_deref() == Some("serial")
        && state
            .executions
            .last()
            .is_some_and(|e| e.status == "failed" && state.execution_stop_requests.contains(&e.id));
    let status = if state.stop_requested || planner_stop || stopped_direct {
        "stopped"
    } else if matches!(
        event.kind,
        EventKind::PlanningFailed { .. }
            | EventKind::PlannerTurnAborted { .. }
            | EventKind::ResultExecutionFailed { .. }
    ) || matches!(&event.kind, EventKind::PlannerReviewFinished { planning, .. } if planning.status.as_deref() == Some("failed"))
    {
        "failed"
    } else {
        match state.phase.as_str() {
            "completed" => "completed",
            "needs_attention" | "publication_failed" | "planning_failed" => "failed",
            "paused"
                if matches!(
                    event.kind,
                    EventKind::Failed { .. } | EventKind::PublicationFailed { .. }
                ) =>
            {
                "failed"
            }
            _ => return None,
        }
    };
    Some((event.sequence, status))
}

pub(in crate::server) fn settled(service: &Arc<Service>, owner: &str, planner_stop: bool) {
    let record = || -> Result<(), String> {
        let rt = service.runtime.lock().map_err(|e| e.to_string())?;
        if rt.state.run_id != owner
            || service.planning.load(Ordering::Acquire)
            || service.driving.load(Ordering::Acquire)
            || rt.active()
            || !rt.root.join("ambient-hooks.sqlite").is_file()
        {
            return Ok(());
        }
        let Some((seq, status)) = terminal(&rt.state, planner_stop) else {
            return Ok(());
        };
        let Some(config) = &rt.state.config else {
            return Ok(());
        };
        enqueue(&rt.root, &config.repository, &rt.state, seq, status)
    };
    if let Err(e) = record() {
        eprintln!("Cannot record settled Hook event: {e}");
    }
}

fn enqueue(
    root: &Path,
    repo: &str,
    state: &Snapshot,
    seq: i64,
    status: &str,
) -> Result<(), String> {
    let run = &state.run_id;
    let mut db = database(root)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    if tx.execute("INSERT INTO internal_turns(run,seq) VALUES(?1,?2) ON CONFLICT(run) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq", params![run,seq]).map_err(|e| e.to_string())? == 0 { return Ok(()); }
    let mut ancestors = BTreeSet::<String>::new();
    {
        let mut stmt = tx
            .prepare("SELECT path FROM internal_causes WHERE run=?1")
            .map_err(|e| e.to_string())?;
        for path in stmt
            .query_map([run], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
        {
            ancestors.extend(
                serde_json::from_str::<Vec<String>>(&path.map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?,
            );
        }
    }
    tx.execute("DELETE FROM internal_causes WHERE run=?1", [run])
        .map_err(|e| e.to_string())?;
    // Only sample under the Run lock if a matching Hook has a local process.
    let source_log = std::cell::LazyCell::new(|| {
        let file = log_path(root, state)?;
        let bytes = fs::metadata(&file).ok()?.len();
        Some((file, bytes))
    });
    let event = HookEvent {
        id: format!("turn:{run}:{seq}"),
        kind: EVENT.into(),
        payload: Map::from_iter([
            ("runId".into(), json!(run)),
            ("status".into(), json!(status)),
        ]),
    };
    let namespaced = std::cell::LazyCell::new(|| HookEvent {
        id: format!("pi:{}", event.id),
        kind: format!("pi:{EVENT}"),
        payload: event.payload.clone(),
    });
    let mut queued = false;
    {
        let mut subs = tx.prepare("SELECT id,active_definition FROM file_hooks WHERE json_extract(active_definition,'$.definition.source.type')='internal'").map_err(|e| e.to_string())?;
        for sub in subs
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?
        {
            let (id, encoded) = sub.map_err(|e| e.to_string())?;
            let active: ActiveHook = serde_json::from_str(&encoded).map_err(|e| e.to_string())?;
            let event = if active.definition.compact.is_some() {
                &*namespaced
            } else {
                &event
            };
            if ancestors.contains(&id)
                || !same_repository_binding(repo, &active.repository)
                || !active.definition.matches_event(event)
            {
                continue;
            }
            let mut lineage: Vec<_> = ancestors.iter().cloned().collect();
            lineage.push(id.clone());
            let needs_log = active.definition.handler().is_some()
                || active.definition.script_path().is_some()
                || active
                    .definition
                    .condition
                    .as_ref()
                    .is_some_and(wake::Condition::needs_log)
                || active
                    .definition
                    .inputs
                    .values()
                    .any(|i| matches!(i, inputs::Input::Command { .. }));
            let origin = Origin {
                lineage,
                source_log: if needs_log {
                    (*source_log).clone()
                } else {
                    None
                },
            };
            let path = serde_json::to_string(&origin).map_err(|e| e.to_string())?;
            queued |= tx.execute(
                "INSERT OR IGNORE INTO internal_pending(hook,event,definition,body,path) VALUES(?1,?2,?3,?4,?5)",
                params![id, event.id, encoded, json!(event).to_string(), path],
            ).map_err(|e| e.to_string())? != 0;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    if queued {
        changes::pending(root);
    }
    Ok(())
}

/// Returns true if another pass is needed even without a new enqueue notification.
pub(super) fn drain(db: &Connection, service: &Arc<Service>, root: &Path) -> Result<bool, String> {
    // NULL means not yet verified, or temporarily unavailable. Skip it before
    // LIMIT so even a large offline backlog cannot starve a ready Hook. A missing
    // manifest is explicitly cancelled by the file synchronizer instead.
    const BATCH: usize = 32;
    let rows = {
        let mut q = db
            .prepare_cached(
                "SELECT p.hook,p.event,p.body,p.path,h.project,
                    CASE WHEN f.active_definition=p.definition THEN p.definition END
             FROM internal_pending p JOIN hooks h ON h.id=p.hook JOIN file_hooks f ON f.id=p.hook
             WHERE f.active_definition IS NOT NULL
             ORDER BY p.rowid LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = q
            .query_map([BATCH], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let more = rows.len() == BATCH;
    let mut remove = db
        .prepare_cached("DELETE FROM internal_pending WHERE hook=?1 AND event=?2")
        .map_err(|e| e.to_string())?;
    for (id, event, body, path, project, definition) in rows {
        if let Some(encoded) = definition {
            // Avoid opening a worker connection on every busy retry. Admission
            // still acquires the real slot atomically in receive().
            if WORKERS.load(Ordering::Acquire) >= WorkerSlot::LIMIT {
                return Ok(true);
            }
            let active: ActiveHook = serde_json::from_str(&encoded).map_err(|e| e.to_string())?;
            // The project can go offline while an admitted turn waits for a slot.
            // Let the synchronizer suspend it rather than consume a failed claim.
            if !Path::new(&active.repository).is_dir() {
                changes::refresh(root, id);
                continue;
            }
            let directory = hook_directory(root, &project, &id)?;
            match receive(
                database(root)?,
                service,
                id.clone(),
                active.repository,
                active.definition,
                &directory,
                serde_json::from_str(&body).map_err(|e| e.to_string())?,
                Origin::from_queue(&path)?,
            ) {
                Err((429, _)) => return Ok(true),
                Err((500, e)) => return Err(e),
                Err((_, e)) => eprintln!("Invalid internal Hook delivery: {e}"),
                Ok(_) => {}
            }
        }
        remove
            .execute(params![id, event])
            .map_err(|e| e.to_string())?;
    }
    Ok(more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_internal_definition_requires_a_known_event() {
        let mut manifest = json!({"name":"Log", "source":{"type":"internal"}, "matchFields":{}, "wakeEvent":"unknown", "triggerScript":"scripts/log.cjs"});
        assert!(serde_json::from_value::<Definition>(manifest.clone())
            .unwrap()
            .validate()
            .is_err());
        for pattern in [json!(EVENT), json!("*"), json!(["conversation.*"])] {
            manifest["wakeEvent"] = pattern;
            assert!(serde_json::from_value::<Definition>(manifest.clone())
                .unwrap()
                .validate()
                .is_ok());
        }
    }

    #[test]
    fn ambient_internal_rejects_impossible_filters_sources_and_payload_fields() {
        let manifest = json!({"name":"Review", "source":{"type":"internal"}, "wakeEvent":"conversation.*",
            "dynamicPrompt":"{{payload.runId}} {{payload.status}} {{payload}} {{event.payload}}"});
        let valid =
            |body| serde_json::from_value::<Definition>(body).is_ok_and(|d| d.validate().is_ok());
        assert!(valid(manifest.clone()));
        for fields in [
            json!({"status":"completd"}),
            json!({"status":false}),
            json!({"stauts":"completed"}),
            json!({"runId":" "}),
            json!({"runId":42}),
        ] {
            let mut bad = manifest.clone();
            bad["matchFields"] = fields;
            assert!(!valid(bad.clone()), "{bad}");
        }
        for status in ["completed", "failed", "stopped"] {
            let mut ok = manifest.clone();
            ok["matchFields"] = json!({"status":status, "runId":"source"});
            assert!(valid(ok));
        }
        for source in ["internal", "external"] {
            let mut bad = manifest.clone();
            bad["source"] = json!({"type":source, "script":"ignored.js"});
            assert!(!valid(bad));
        }
        let mut nested = manifest;
        nested["dynamicPrompt"] = json!("{{payload.revision.id}}");
        assert!(!valid(nested.clone()));
        nested["source"] = json!({"type":"external"});
        nested["matchFields"] = json!({"revision":{"id":2}});
        assert!(valid(nested));
    }

    #[test]
    fn ambient_internal_compile_revisions_bind_their_cause_once() {
        let root = tempfile::tempdir().unwrap();
        let db = initialize_database(root.path()).unwrap();
        let state = Snapshot {
            run_id: "compile".into(),
            ..Default::default()
        };
        let active = json!({"repository":"project", "definition":{"name":"Review", "wakeEvent":EVENT,
            "source":{"type":"internal"}, "dynamicPrompt":"Review"}});
        db.execute(
            "INSERT INTO file_hooks VALUES('review',?1)",
            [active.to_string()],
        )
        .unwrap();
        let count = || {
            db.query_row("SELECT COUNT(*) FROM internal_pending", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        for (seq, kind, status) in [
            (
                1,
                EventKind::GraphRevised {
                    graph: None,
                    planning_id: "revision".into(),
                    planning: Default::default(),
                    invalidated: vec![],
                    source_head: None,
                },
                "completed",
            ),
            (
                2,
                EventKind::PlannerTurnAborted {
                    planning: Default::default(),
                },
                "failed",
            ),
        ] {
            dispatch(&state.run_id, vec!["review".into()], || {
                input_committed(Some(root.path()), &state.run_id, &kind);
            });
            enqueue(root.path(), "project", &state, seq, status).unwrap();
            assert_eq!(count(), 0);
        }
        // A later unrelated human turn still reaches the same Hook.
        enqueue(root.path(), "project", &state, 3, "completed").unwrap();
        assert_eq!(count(), 1);
    }

    #[test]
    fn ambient_internal_terminal_evidence_is_not_a_node_or_approval_notification() {
        let mut state = Snapshot::default();
        state.events.push(crate::model::Event {
            sequence: 4,
            timestamp: 1,
            kind: EventKind::Settled,
        });
        for (phase, expected) in [
            ("running", None),
            ("planning", None),
            ("awaiting_approval", None),
            ("paused", None),
            ("completed", Some((4, "completed"))),
            ("needs_attention", Some((4, "failed"))),
        ] {
            state.phase = phase.into();
            assert_eq!(terminal(&state, false), expected);
        }
        state.events.push(crate::model::Event {
            sequence: 5,
            timestamp: 1,
            kind: EventKind::ConversationRenamed {
                title: "another name".into(),
            },
        });
        state.phase = "completed".into();
        assert_eq!(terminal(&state, false), Some((4, "completed")));
        state.events.push(crate::model::Event {
            sequence: 6,
            timestamp: 1,
            kind: EventKind::PlannerTurnAborted {
                planning: Default::default(),
            },
        });
        assert_eq!(terminal(&state, false), Some((6, "failed")));
        assert_eq!(terminal(&state, true), Some((6, "stopped")));
    }

    #[test]
    fn ambient_internal_log_tracks_direct_origin_or_planner_and_freezes_the_byte_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let db = initialize_database(&root).unwrap();
        let def = json!({"repository":"repo", "definition":{"source":{"type":"internal"},
            "name":"Inspect", "wakeEvent":"conversation.*", "condition":"scripts/check.cjs", "dynamicPrompt":"{{condition.summary}}: {{payload}}"}});
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(
            root.join("scripts").join("check.cjs"),
            r#"
const fs = require('node:fs');
const event = JSON.parse(fs.readFileSync(0, 'utf8'));
const bytes = fs.readFileSync(process.env.PI_N_SOURCE_LOG);
const entry = JSON.parse(bytes.subarray(0, Number(process.env.PI_N_SOURCE_LOG_BYTES)));
console.log(JSON.stringify({match:event.payload.status==='completed',summary:entry.text}));
"#,
        )
        .unwrap();
        db.execute(
            "INSERT INTO file_hooks VALUES('inspect',?1)",
            [def.to_string()],
        )
        .unwrap();
        let active: ActiveHook = serde_json::from_value(def).unwrap();
        let uuid = || Uuid::new_v4().to_string();
        let mut state = Snapshot {
            run_id: uuid(),
            plan_type: Some("graph".into()),
            ..Default::default()
        };
        state.graph.nodes.push(Node {
            id: "task".into(),
            task: "test".into(),
        });
        let session = uuid();
        for n in 1..=2 {
            state.executions.push(serde_json::from_value(json!({"id":uuid(), "sessionId":session,
                "node":"task", "revision":1, "attempt":n, "worktree":"", "before":"", "status":"completed", "startedAt":n})).unwrap());
        }
        let planner = root
            .join("planner-sessions")
            .join(&state.run_id)
            .join(format!("test_{}.jsonl", state.run_id));
        let direct = root
            .join("sessions")
            .join(&state.executions[0].id)
            .join(format!("test_{session}.jsonl"));
        let first = "{\"type\":\"message\",\"text\":\"交付\"}\n";
        for path in [&planner, &direct] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, first).unwrap();
        }
        enqueue(&root, "repo", &state, 1, "completed").unwrap();
        state.plan_type = Some("serial".into());
        enqueue(&root, "repo", &state, 2, "completed").unwrap();
        for (seq, path) in [(1, &planner), (2, &direct)] {
            fs::write(path, format!("{first}{first}")).unwrap();
            let (body, context): (String, String) = db
                .query_row(
                    "SELECT body,path FROM internal_pending WHERE event=?1",
                    [format!("turn:{}:{seq}", state.run_id)],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert!(!body.contains("交付"));
            let event: HookEvent = serde_json::from_str(&body).unwrap();
            let host = crate::native::host_path(path);
            let origin = Origin::from_queue(&context).unwrap();
            assert_eq!(origin.source_log, Some((host, first.len() as u64)));
            let payload = json!({"runId":state.run_id,"status":"completed"});
            assert_eq!(json!(event.payload), payload);
            let process = trigger_script::Context {
                project: tmp.path().to_str().unwrap(),
                directory: &root,
                event: &body,
                source_log: origin.source_log.as_ref(),
            };
            let verdict = active
                .definition
                .condition
                .as_ref()
                .unwrap()
                .evaluate(&process)
                .unwrap()
                .unwrap();
            let task = active
                .definition
                .prepare_wake("inspect", &root, &event, Some(&verdict))
                .unwrap()
                .unwrap();
            assert_eq!(
                task.finish(None, |_| unreachable!()).unwrap(),
                format!("交付: {payload}")
            );
        }
    }

    #[test]
    fn ambient_compact_internal_subscription_queues_once_with_a_trusted_log_for_the_handler() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let db = initialize_database(&root).unwrap();
        let state = Snapshot {
            run_id: Uuid::new_v4().to_string(),
            plan_type: Some("graph".into()),
            ..Default::default()
        };
        let log = root
            .join("planner-sessions")
            .join(&state.run_id)
            .join(format!("pi_{}.jsonl", state.run_id));
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, "turn\n").unwrap();
        for (id, on) in [
            (
                "mixed",
                json!(["*", "pi:*", {"event":"pi:conversation.turn.ended", "runId":"current"}]),
            ),
            ("external", json!("*")),
        ] {
            let definition = compact::parse(
                json!({"on":on,"handler":"scripts/read.cjs"})
                    .to_string()
                    .as_bytes(),
                Some(&state.run_id),
            )
            .unwrap();
            let snapshot = ActiveHook {
                repository: "repo".into(),
                definition,
            };
            db.execute(
                "INSERT INTO file_hooks VALUES(?1,?2)",
                params![id, serde_json::to_string(&snapshot).unwrap()],
            )
            .unwrap();
        }
        enqueue(&root, "repo", &state, 1, "completed").unwrap();
        enqueue(&root, "repo", &state, 1, "completed").unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM internal_pending", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        let (body, path): (String, String) = db
            .query_row(
                "SELECT body,path FROM internal_pending WHERE hook='mixed'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"id":format!("pi:turn:{}:1", state.run_id),"type":"pi:conversation.turn.ended","payload":{"runId":state.run_id,"status":"completed"}})
        );
        assert_eq!(
            Origin::from_queue(&path).unwrap().source_log,
            Some((crate::native::host_path(&log), 5))
        );
    }

    #[test]
    fn ambient_internal_matches_owner_source_and_one_turn_at_a_time() {
        let root = tempfile::tempdir().unwrap();
        let db = initialize_database(root.path()).unwrap();
        let inbox = changes::Inbox::register(root.path());
        for (id, project, filter) in [
            ("a", "project", json!({})),
            (
                "b",
                "project",
                json!({"runId":"target", "status":"completed"}),
            ),
            ("other", "elsewhere", json!({})),
        ] {
            let def = json!({"repository":project,"definition":{"name":id,"source":{"type":"internal"},"wakeEvent":EVENT,"matchFields":filter,"dynamicPrompt":"Review"}});
            db.execute(
                "INSERT INTO file_hooks VALUES(?1,?2)",
                params![id, def.to_string()],
            )
            .unwrap();
        }
        let recipients = |seq| {
            let mut q = db
                .prepare("SELECT hook FROM internal_pending WHERE event=?1 ORDER BY hook")
                .unwrap();
            q.query_map([format!("turn:target:{seq}")], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let bind = |path: Vec<String>| {
            dispatch("target", path, || {
                input_committed(
                    Some(root.path()),
                    "target",
                    &EventKind::Invalidated {
                        nodes: vec!["task".into()],
                        target: "task".into(),
                        instruction: "Review".into(),
                        human: true,
                        request_id: None,
                        images: None,
                        workspace: None,
                        shared_workspace: false,
                        source_direct: true,
                    },
                )
            })
        };
        let target = Snapshot {
            run_id: "target".into(),
            ..Default::default()
        };
        bind(vec!["a".into()]);
        enqueue(root.path(), "project", &target, 3, "completed").unwrap();
        assert_eq!(recipients(3), ["b"]);
        let work = inbox.take(std::time::Duration::ZERO);
        assert!(work.drain && work.ids.is_empty() && !work.all);
        bind(vec!["a".into(), "b".into()]);
        enqueue(root.path(), "project", &target, 3, "completed").unwrap();
        enqueue(root.path(), "project", &target, 4, "completed").unwrap();
        assert!(recipients(4).is_empty());
        assert!(!inbox.take(std::time::Duration::ZERO).drain);
        enqueue(root.path(), "project", &target, 7, "completed").unwrap();
        assert_eq!(recipients(7), ["a", "b"]);
        enqueue(root.path(), "project", &target, 10, "failed").unwrap();
        assert_eq!(recipients(10), ["a"]);
        let body: String = db
            .query_row("SELECT body FROM internal_pending LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"id":"turn:target:3", "type":EVENT,"payload":{"runId":"target","status":"completed"}})
        );
    }
}

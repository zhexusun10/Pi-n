use super::*;
use std::time::Duration;

fn runtime(root: &std::path::Path, repository: &std::path::Path, ids: &[&str]) -> Runtime {
    let mut rt = Runtime::open(root).unwrap();
    let config = serde_json::json!({
        "repository":repository, "model":"mock/model", "maxParallel":1, "postTaskReview":false
    });
    #[cfg(feature = "fixture")]
    let config = {
        let mut config = config;
        config["engine"] = crate::fixture::ENGINE.into();
        config
    };
    let config = serde_json::from_value(config).unwrap();
    rt.create(
        Graph {
            original_goal: "pipeline".into(),
            nodes: ids
                .iter()
                .map(|&id| Node {
                    id: id.into(),
                    task: id.into(),
                })
                .collect(),
            edges: vec![],
        },
        config,
    )
    .unwrap();
    rt
}

fn service(rt: Runtime) -> Arc<Service> {
    Arc::new(Service {
        runtime: Mutex::new(rt),
        driving: AtomicBool::new(false),
        drive_signal: (Mutex::new(0), Condvar::new()),
        planning: AtomicBool::new(false),
        extension: PathBuf::new(),
    })
}

fn reject_logs(root: &std::path::Path) {
    rusqlite::Connection::open(root.join("events.sqlite")).unwrap().execute_batch(
        "CREATE TRIGGER reject_logs BEFORE INSERT ON execution_logs BEGIN SELECT RAISE(ABORT, 'simulated disk failure'); END;"
    ).unwrap();
}

#[test]
fn runtime_pipeline_writer_notifies_before_flush_and_fails_all_barriers() {
    let temp = tempfile::tempdir().unwrap();
    let service = service(runtime(temp.path(), temp.path(), &["task"]));
    reject_logs(temp.path());
    let failure = WriterFailure::default();
    let (tx, rx) = output_channel();
    let worker = {
        let service = service.clone();
        let failure = failure.clone();
        thread::spawn(move || persist_outputs(service, rx, failure))
    };
    tx.send(OutputMessage::Text {
        execution_id: "x".into(),
        text: "first".into(),
    })
    .unwrap();
    let (generation, cv) = &service.drive_signal;
    let (signal, _) = cv
        .wait_timeout_while(generation.lock().unwrap(), Duration::from_secs(5), |g| {
            *g == 0
        })
        .unwrap();
    assert_eq!(*signal, 1);
    drop(signal);
    let error = failure.get().unwrap();
    assert!(error.contains("simulated disk failure"));
    for _ in 0..2 {
        let (reply, ack) = std::sync::mpsc::channel();
        tx.send(OutputMessage::Flush(reply)).unwrap();
        assert_eq!(
            &ack.recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap_err(),
            error
        );
    }
    drop(tx);
    worker.join().unwrap();
}

#[test]
#[cfg(feature = "fixture")]
fn runtime_pipeline_write_fault_halts_independent_work_and_persists_infrastructure_failure() {
    let temp = tempfile::tempdir().unwrap();
    let project = crate::fixture::repository(temp.path()).unwrap();
    let mut rt = runtime(temp.path(), &project, &["first", "second"]);
    rt.set_route("graph").unwrap();
    rt.approve().unwrap();
    reject_logs(temp.path());
    let service = service(rt);
    drive(service.clone());
    let start = std::time::Instant::now();
    while service.driving.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::sleep(Duration::from_millis(20));
    }
    let rt = service.runtime.lock().unwrap();
    let snapshot = rt.store.load(&rt.state.run_id).unwrap();
    assert!(snapshot.paused);
    assert_eq!(snapshot.executions.len(), 1);
    assert_eq!(
        snapshot.nodes["first"].failure_kind,
        Some(FailureKind::Persistence)
    );
    assert_eq!(snapshot.nodes["second"].status, "waiting");
}

#[test]
fn runtime_pipeline_log_bounds_live_preview_and_commits_only_real_delivery_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let mut rt = runtime(temp.path(), temp.path(), &["task"]);
    let exec: Execution = serde_json::from_value(serde_json::json!({
        "id":"x", "node":"task", "sessionId":"x", "worktree":"", "startedAt":1,
        "revision":1, "attempt":1, "before":"", "status":"running", "output":""
    }))
    .unwrap();
    rt.emit(EventKind::Started {
        execution: exec.clone(),
        message_sequences: None,
        fresh_restart: false,
    })
    .unwrap();
    for id in ["a", "b", "c"] {
        rt.emit(EventKind::Steered {
            execution_id: "x".into(),
            node: "task".into(),
            instruction: "same".into(),
            request_id: Some(id.into()),
            images: None,
        })
        .unwrap();
    }
    let output = |text: String| EventKind::Output {
        execution_id: "x".into(),
        text,
    };
    let data = "输出".repeat(60_000);
    rt.emit_outputs(vec![
        output("{\"type\":\"tool_execution_".into()),
        output("start\",\"toolName\":\"bash\"}\n".into()),
        output(format!("{data}\n")),
    ])
    .unwrap();
    let frames = [
        serde_json::json!({"type":"response","command":"prompt","success":true,"id":"unrelated"}),
        serde_json::json!({"type":"message_start","piNRequestId":"a","message":{"role":"user"}}),
        serde_json::json!({"type":"response","command":"prompt","success":true,"id":"a"}),
        serde_json::json!({"type":"response","command":"prompt","success":false,"id":"b","error":"rejected"}),
    ];
    rt.emit_outputs(frames.iter().map(|v| output(format!("{v}\n"))).collect())
        .unwrap();
    let live = &rt.state.executions[0];
    assert!(live.output_bytes > data.len());
    assert!(live.output.len() <= 256 * 1024);
    assert_eq!(live.metrics.as_ref().unwrap().tools, 1);
    rt.finish(&exec, Ok(("ok".into(), "done".into()))).unwrap();
    let state = rt.store.load(&rt.state.run_id).unwrap();
    let log = rt
        .store
        .execution_log_page(&state.run_id, "x", 0, usize::MAX)
        .unwrap();
    assert!(log.content.contains(&data));
    assert_eq!(state.executions[0].metrics.as_ref().unwrap().tools, 1);
    let statuses: Vec<_> = state
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::NodeSteerStatus {
                request_id, status, ..
            } => Some((request_id.as_str(), *status)),
            _ => None,
        })
        .collect();
    assert_eq!(
        statuses,
        [
            ("a", DeliveryStatus::Consumed),
            ("b", DeliveryStatus::Failed),
            ("c", DeliveryStatus::Unknown)
        ]
    );
}

use super::*;
use serde_json::json;

fn service(root: &std::path::Path) -> Arc<Service> {
    Arc::new(Service {
        runtime: Mutex::new(Runtime::open_lazy(root).unwrap()),
        driving: AtomicBool::new(false),
        drive_signal: (Mutex::new(0), Condvar::new()),
        planning: AtomicBool::new(false),
        extension: root.join("unused"),
    })
}

#[cfg(unix)]
#[test]
fn browser_terminal_http_runs_in_workspace_replays_output_and_checks_origin() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let service = service(temp.path());
    let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let address = server.server_addr().to_ip().unwrap();
    let worker_server = Arc::clone(&server);
    let web_root = temp.path().to_path_buf();
    let worker = std::thread::spawn(move || {
        while let Ok(request) = worker_server.recv() {
            handle_http_request(request, &service, &web_root, address.port());
        }
    });
    let post = |command: &str, body: serde_json::Value, origin: &str| {
        let mut socket = TcpStream::connect(address).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let body = body.to_string();
        write!(socket, "POST /api/{command} HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    };
    let create = json!({"workspacePath":temp.path(),"cols":90,"rows":28});
    assert!(post("terminal_create", create.clone(), "https://untrusted.invalid").starts_with("HTTP/1.1 403"));
    let origin = format!("http://{address}");
    let result = post("terminal_create", create, &origin);
    assert!(result.starts_with("HTTP/1.1 200"), "{result}");
    let created: serde_json::Value = serde_json::from_str(result.split_once("\r\n\r\n").unwrap().1).unwrap();
    let id = created["result"]["sessionId"].as_str().unwrap();
    assert!(post("terminal_resize", json!({"sessionId":id,"cols":100,"rows":32}), &origin).starts_with("HTTP/1.1 200"));
    assert!(post("terminal_write", json!({"sessionId":id,"data":"printf 'web-%s\\n' terminal-ready > pty-proof.txt; exit\r"}), &origin).starts_with("HTTP/1.1 200"));
    // A shell may echo typed input one character at a time, so output can span
    // many 32-chunk pages. Follow the cursor as the browser does; `exited` is
    // only reported on the page that reaches the end of the output.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut cursor = 0u64;
    let mut total_chunks = 0usize;
    let (final_page, final_cursor) = loop {
        let response = post("terminal_read", json!({"sessionId":id,"cursor":cursor}), &origin);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let page: serde_json::Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        total_chunks += page["result"]["chunks"].as_array().unwrap().len();
        if page["result"]["exited"] == true { break (page, cursor); }
        assert!(Instant::now() < deadline, "shell did not exit: {page}");
        let next = page["result"]["cursor"].as_u64().unwrap();
        if page["result"]["more"] != true { std::thread::sleep(Duration::from_millis(20)); }
        cursor = next;
    };
    assert_eq!(final_page["result"]["exitCode"], 0);
    assert!(total_chunks > 0);
    assert_eq!(fs::read_to_string(temp.path().join("pty-proof.txt")).unwrap(), "web-terminal-ready\n");
    let replay = post("terminal_read", json!({"sessionId":id,"cursor":final_cursor}), &origin);
    let replay: serde_json::Value = serde_json::from_str(replay.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(replay, final_page);
    assert!(post("terminal_kill", json!({"sessionId":id}), &origin).starts_with("HTTP/1.1 200"));
    assert!(post("terminal_read", json!({"sessionId":id}), &origin).starts_with("HTTP/1.1 404"));
    server.unblock();
    worker.join().unwrap();
}

#[test]
fn browser_poll_uses_deltas_for_matching_versions_and_full_projection_after_a_missed_base() {
    let temp = tempfile::tempdir().unwrap();
    let service = service(temp.path());
    {
        let mut runtime = service.runtime.lock().unwrap();
        runtime.state.run_id = Uuid::new_v4().to_string();
        runtime.state.graph.original_goal = "large unchanged graph".repeat(1000);
    }
    let first = dispatch(
        &service,
        "snapshot_if_changed",
        json!({"detail":"metadata","delta":true}),
    )
    .unwrap();
    service.runtime.lock().unwrap().state.phase = "running".into();
    service.runtime.lock().unwrap().touch();
    let next = dispatch(
        &service,
        "snapshot_if_changed",
        json!({"detail":"metadata","delta":true,"version":first["version"]}),
    )
    .unwrap();
    assert!(next["snapshot"].is_null());
    assert_eq!(next["delta"]["set"]["phase"], "running");
    assert!(next["delta"]["set"]["graph"].is_null());
    assert_eq!(next["delta"]["baseVersion"], first["version"]);
    assert!(next.to_string().len() * 10 < first.to_string().len());
    service.runtime.lock().unwrap().touch();
    let missed = dispatch(
        &service,
        "snapshot_if_changed",
        json!({"detail":"metadata","delta":true,"version":first["version"]}),
    )
    .unwrap();
    assert!(missed["delta"].is_null());
    assert_eq!(missed["snapshot"]["phase"], "running");
    let unchanged = dispatch(
        &service,
        "snapshot_if_changed",
        json!({"detail":"metadata","delta":true,"version":missed["version"]}),
    )
    .unwrap();
    assert!(unchanged["snapshot"].is_null());
    assert!(unchanged["delta"].is_null());
    assert!(unchanged["busy"].is_null());
}

#[test]
fn planner_frames_send_either_parsed_data_or_raw_diagnostics() {
    let parsed = serde_json::to_value(crate::api_contract::PlannerOutputFrame::from_line(
        r#"{"type":"message_update","delta":"中文🚀"}"#,
    ))
    .unwrap();
    assert!(parsed.get("raw").is_none());
    assert_eq!(parsed["event"]["delta"], "中文🚀");
    let raw = serde_json::to_value(crate::api_contract::PlannerOutputFrame::from_line(
        "diagnostic text",
    ))
    .unwrap();
    assert_eq!(raw, json!({"raw":"diagnostic text"}));
}

#[test]
fn http_receipts_prevent_repeated_writes_before_service_creation_and_expose_machine_errors() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    let temp = tempfile::tempdir().unwrap();
    let service = service(temp.path());
    let run = Uuid::new_v4().to_string();
    service.runtime.lock().unwrap().state.run_id = run.clone();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let address = server.server_addr().to_ip().unwrap();
    let worker_service = service.clone();
    let root = temp.path().to_path_buf();
    let worker = thread::spawn(move || {
        for _ in 0..7 {
            handle_http_request(
                server.recv().unwrap(),
                &worker_service,
                &root,
                address.port(),
            );
        }
    });
    let post = |command: &str, body: serde_json::Value, token: Option<&str>| {
        let mut socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let body = body.to_string();
        let token = token
            .map(|token| format!("X-Pi-N-Operation: {token}\r\n"))
            .unwrap_or_default();
        write!(socket,"POST /api/{command} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n{token}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        (
            headers.to_owned(),
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
        )
    };
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let token = format!("{}:{time}:{}", api_transport::instance(), Uuid::new_v4());
    let body = json!({"runId":run,"title":"First title","detail":"metadata"});
    let (headers, first) = post("composer_rename", body.clone(), Some(&token));
    assert!(headers.starts_with("HTTP/1.1 200"), "{first}");
    assert!(headers.contains("X-Pi-N-Instance:"));
    let count = service.runtime.lock().unwrap().state.events.len();
    let (headers, second) = post("composer_rename", body, Some(&token));
    assert!(headers.contains("X-Pi-N-Replayed: 1"));
    assert_eq!(second, first);
    assert_eq!(service.runtime.lock().unwrap().state.events.len(), count);
    let (headers, conflict) = post(
        "composer_rename",
        json!({"runId":run,"title":"Different title"}),
        Some(&token),
    );
    assert!(headers.starts_with("HTTP/1.1 409 Conflict"));
    assert_eq!(conflict["errorInfo"]["code"], "IDEMPOTENCY_CONFLICT");
    let (_, receipt) = post("operation_status", json!({"operationId":token}), None);
    assert_eq!(receipt["result"]["state"], "completed");
    let (headers, missing) = post("snapshot", json!({"runId":Uuid::new_v4()}), None);
    assert!(headers.starts_with("HTTP/1.1 404 Not Found"));
    assert_eq!(missing["errorInfo"]["code"], "RUN_NOT_FOUND");
    let withdrawal_id = Uuid::new_v4().to_string();
    let large_message = "recovered draft ".repeat(80_000);
    service
        .runtime
        .lock()
        .unwrap()
        .emit(EventKind::QueueWithdrawalRecorded {
            request_id: withdrawal_id.clone(),
            node: None,
            messages: vec![RecalledMessage {
                text: large_message.clone(),
                images: None,
            }],
        })
        .unwrap();
    let count = service.runtime.lock().unwrap().state.events.len();
    for _ in 0..2 {
        let (headers, reply) = post(
            "composer_command",
            json!({
                "runId":run,"node":null,"operation":"withdraw","requestId":withdrawal_id,"detail":"metadata"
            }),
            Some("expired-backend-token"),
        );
        assert!(
            headers.starts_with("HTTP/1.1 200"),
            "{}",
            &reply.to_string()[..200]
        );
        assert_eq!(reply["result"]["messages"][0]["text"], large_message);
        assert_eq!(service.runtime.lock().unwrap().state.events.len(), count);
    }
    worker.join().unwrap();
}

#[test]
fn ambient_hook_http_validates_project_and_delivers_once_to_a_direct_conversation() {
    use std::net::TcpStream;
    use std::time::{Duration, Instant};
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let repo = project.path();
    let service = service(data.path());
    let id = {
        let mut rt = service.runtime.lock().unwrap();
        let config: Config =
            serde_json::from_value(json!({"repository":repo, "model":"test/model"})).unwrap();
        rt.create(
            Graph {
                original_goal: "task".into(),
                nodes: vec![Node {
                    id: "task".into(),
                    task: "test".into(),
                }],
                edges: vec![],
            },
            config,
        )
        .unwrap();
        rt.set_route("serial").unwrap();
        rt.emit(EventKind::Approved {
            base: "fixture".into(),
        })
        .unwrap();
        rt.state.run_id.clone()
    };
    let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let addr = server.server_addr().to_ip().unwrap();
    let _port = BoundPortGuard::set(addr.port());
    let http = Arc::clone(&server);
    let backend = service.clone();
    let root = data.path().to_owned();
    let worker = thread::spawn(move || {
        while let Ok(req) = http.recv() {
            handle_http_request(req, &backend, &root, addr.port());
        }
    });
    let post = |url: &str, token: &str, body: &serde_json::Value| {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let body = body.to_string();
        write!(stream,"POST {url} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, data) = response.split_once("\r\n\r\n").unwrap();
        (
            head.split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap(),
            serde_json::from_str::<serde_json::Value>(data).unwrap(),
        )
    };
    let other = tempfile::tempdir().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    ambient_hooks::watch(&service, data.path(), addr.port(), stop.clone()).unwrap();
    let destination = |path: &std::path::Path| {
        let (status, body) = post("/api/ambient_hook_draft", "", &json!({"repository":path}));
        assert_eq!(status, 200, "{body}");
        let result = body["result"].as_object().unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(
            result["dataRoot"],
            json!(crate::native::host_path(data.path()))
        );
        let manifest = PathBuf::from(result["definitionPath"].as_str().unwrap());
        let scripts = PathBuf::from(result["scriptsDirectory"].as_str().unwrap());
        assert_eq!(scripts, manifest.with_file_name("scripts"));
        assert!(scripts.is_dir());
        manifest
    };
    fn wait_for(mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !check() {
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for a Hook file update"
            );
            thread::sleep(Duration::from_millis(40));
        }
    }
    let connection = |file: &std::path::Path| -> serde_json::Value {
        fs::read(file.with_file_name("connection.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    };
    let definition = json!({"name":"CI","wakeEvent":"build","matchFields":{"status":"failed"},
        "targetRunId":id, "triggerScript":"scripts/check build.cjs",
        "dynamicPrompt":"Inspect {{payload.branch}}. If needed, use {{hook.dir}}/scripts/analyze.js."});
    // Write in the author's Hook directory and route to a run in a different project.
    let manifest = destination(other.path());
    assert!(manifest.is_absolute() && manifest.starts_with(data.path().join("ambient-hooks")));
    assert!(!manifest.exists());
    assert_ne!(destination(other.path()), manifest);
    let dir = manifest.parent().unwrap();
    let project_key = crate::path_identity::path_key(other.path());
    let key = git2::Oid::hash_object(git2::ObjectType::Blob, project_key.as_bytes()).unwrap();
    assert!(dir.starts_with(data.path().join("ambient-hooks").join(key.to_string())));
    let write_manifest = |body: &serde_json::Value| {
        crate::path_safety::write_file_no_follow(&manifest, &serde_json::to_vec(body).unwrap())
            .unwrap();
    };
    let script = dir.join("scripts").join("check build.cjs");
    fs::write(
        &script,
        r#"const fs = require('node:fs');
const event = JSON.parse(fs.readFileSync(0, 'utf8'));
fs.appendFileSync('calls', event.id + '\n');
process.stdout.write(event.payload.branch + ' {{payload.untouched}}');
process.stderr.write('diagnostic');
process.exitCode = event.payload.exitCode || 0;"#,
    )
    .unwrap();
    write_manifest(&definition);
    wait_for(|| connection(&manifest)["status"] == "invalid");
    let mut disk = definition.clone();
    disk["projectPath"] = json!(repo);
    write_manifest(&disk);
    wait_for(|| connection(&manifest)["status"] == "active");
    let saved = connection(&manifest);
    assert_eq!(saved["definitionPath"], json!(manifest));
    assert_eq!(
        saved["projectPath"],
        json!(crate::native::host_path(
            &crate::path_identity::actual_path(repo).unwrap()
        ))
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&manifest).unwrap()).unwrap(),
        disk
    );
    let token = saved["token"].as_str().unwrap();
    let events = saved["url"]
        .as_str()
        .unwrap()
        .strip_prefix(&format!("http://{addr}"))
        .unwrap();
    let event = json!({"id":"one","type":"build","payload":{"status":"failed","branch":"main"}});
    assert_eq!(post(events, "wrong", &event).0, 403);
    let mut skipped = event.clone();
    skipped["type"] = json!("other");
    assert_eq!(post(events, token, &skipped).1["status"], "ignored");
    let mut mismatch = event.clone();
    mismatch["payload"]["status"] = json!("ok");
    assert_eq!(post(events, token, &mismatch).1["status"], "ignored");
    assert!(!repo.join("calls").exists());
    let (status, receipt) = post(events, token, &event);
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(receipt["runId"], id);
    wait_for(|| post(events, token, &event).1["status"] == "submitted");
    assert_eq!(post(events, token, &skipped).0, 409);
    let script_result = |event_id: &str| {
        let rt = service.runtime.lock().unwrap();
        let mut prompts = rt.state.events.iter().filter_map(|e| {
            let EventKind::NodeMessaged { instruction, .. } = &e.kind else {
                return None;
            };
            let prompt: serde_json::Value = serde_json::from_str(instruction).ok()?;
            (prompt["event"]["id"] == event_id).then_some(prompt)
        });
        let prompt = prompts
            .next()
            .expect("delivered a task to the coding agent");
        assert!(prompts.next().is_none());
        let (task, report) = prompt["task"]
            .as_str()
            .unwrap()
            .split_once("\n\nTrigger script result:\n")
            .unwrap();
        assert!(
            task.contains("Inspect main")
                && task.contains("analyze.js")
                && !task.contains("{{hook.dir}}")
        );
        serde_json::from_str::<serde_json::Value>(report).unwrap()
    };
    let report = script_result("one");
    assert_eq!(report["exitCode"], 0);
    assert!(report["error"].is_null());
    assert_eq!(report["stdout"], "main {{payload.untouched}}");
    assert_eq!(report["stderr"], "diagnostic");
    assert_eq!(report["cwd"], saved["projectPath"]);
    assert_eq!(report["path"], json!(crate::native::host_path(&script)));
    assert_eq!(report["args"], json!([report["path"]]));
    assert_eq!(report["program"], "node");
    let mut failing = event.clone();
    failing["id"] = json!("two");
    failing["payload"]["exitCode"] = json!(7);
    assert_eq!(post(events, token, &failing).0, 202);
    wait_for(|| post(events, token, &failing).1["status"] == "submitted");
    let failure = script_result("two");
    assert_eq!(failure["exitCode"], 7);
    assert_eq!(failure["stderr"], "diagnostic");
    assert!(failure["error"].is_string());
    fs::remove_file(&script).unwrap();
    let mut missing = event.clone();
    missing["id"] = json!("three");
    assert_eq!(post(events, token, &missing).0, 202);
    wait_for(|| post(events, token, &missing).1["status"] == "submitted");
    let failure = script_result("three");
    assert!(failure["exitCode"].is_null());
    assert!(failure["error"].as_str().unwrap().contains("missing"));
    assert_eq!(
        fs::read_to_string(repo.join("calls")).unwrap(),
        "one\ntwo\n"
    );
    let runs =
        |repo| post("/api/ambient_hook_runs", "", &json!({"repository":repo})).1["result"].clone();
    assert_eq!(runs(repo), json!([{"runId":id,"name":"CI"}]));
    assert_eq!(runs(other.path()), json!([]));
    #[cfg(all(
        not(feature = "fixture"),
        any(target_os = "linux", target_os = "macos")
    ))]
    {
        let granted =
            ambient_hooks::run_script_directories(data.path(), &id, repo.to_str().unwrap())
                .unwrap();
        assert_eq!(granted, vec![dir.join("scripts").canonicalize().unwrap()]);
        assert!(crate::native::validate_read_only_data_directory(data.path(), &granted[0]).is_ok());
        assert!(ambient_hooks::run_script_directories(
            data.path(),
            &id,
            other.path().to_str().unwrap()
        )
        .unwrap()
        .is_empty());
    }
    // The managed script stays in the user's project, outside local data.
    let listener = repo.join("watch.cjs");
    fs::write(
        &listener,
        r#"const fs = require('node:fs');
const n = fs.existsSync('starts') ? Number(fs.readFileSync('starts','utf8'))+1 : 1;
fs.writeFileSync('starts', String(n)); fs.writeFileSync('seen-'+n,process.env.PI_N_PROJECT);
if (n > 1) setInterval(()=>{},1000);"#,
    )
    .unwrap();
    disk["source"] = json!({"type":"managed","program":"node","script":listener});
    write_manifest(&disk);
    wait_for(|| dir.join("seen-2").is_file());
    assert_eq!(
        fs::read_to_string(dir.join("seen-2")).unwrap(),
        saved["projectPath"]
    );
    assert_eq!(connection(&manifest)["token"], token);
    // Deleting just the manifest stops the listener and disables event admission.
    fs::remove_file(&manifest).unwrap();
    wait_for(|| !dir.join("connection.json").exists());
    assert_eq!(post(events, token, &event).0, 409);
    // Old SQLite-only definitions retain the hook ID, credentials and original project.
    let legacy = json!({"name":"Legacy", "wakeEvent":"ready", "dynamicPrompt":"Review", "matchFields":{}, "projectPath":"   "});
    let db = rusqlite::Connection::open(data.path().join("ambient-hooks.sqlite")).unwrap();
    db.execute(
        "UPDATE hooks SET definition=?1 WHERE id=?2",
        rusqlite::params![legacy.to_string(), events.split('/').nth(2).unwrap()],
    )
    .unwrap();
    ambient_hooks::restore(data.path(), addr.port()).unwrap();
    wait_for(|| connection(&manifest)["status"] == "active");
    assert_eq!(connection(&manifest)["token"], token);
    assert_eq!(
        connection(&manifest)["projectPath"],
        json!(crate::native::host_path(
            &crate::path_identity::actual_path(other.path()).unwrap()
        ))
    );
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    stop.store(true, Ordering::SeqCst);
    ambient_hooks::shutdown(data.path());
    server.unblock();
    worker.join().unwrap();
}

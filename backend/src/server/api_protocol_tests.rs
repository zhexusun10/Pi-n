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
    let (status, catalog) = post(
        "/api/ambient_hook_context",
        "",
        &json!({
            "repository":repo, "projects":[
                {"name":"Author","path":repo}, {"name":"Billing","path":other.path()},
                {"name":"Duplicate","path":repo}, {"name":"Duplicate","path":other.path()}
            ]
        }),
    );
    assert_eq!(status, 200, "{catalog}");
    let ctx = &catalog["result"]["contextId"];
    assert!(ctx.is_string());
    assert_eq!(
        catalog["result"]["projects"],
        json!(["Author", "Billing", "Duplicate", "Duplicate"])
    );
    assert!(!catalog.to_string().contains(repo.to_str().unwrap()));
    assert!(!catalog.to_string().contains(other.path().to_str().unwrap()));
    for name in ["Duplicate", "Unknown"] {
        assert_eq!(
            post(
                "/api/prepare_ambient_hook",
                "",
                &json!({"contextId":ctx,"project":name})
            )
            .0,
            400
        );
    }
    assert!(!data.path().join("ambient-hooks").exists());
    let prepare = |selection: serde_json::Value| {
        let (status, body) = post("/api/prepare_ambient_hook", "", &selection);
        assert_eq!(status, 200, "{body}");
        let editor = body["result"]["editor"].as_str().unwrap().to_string();
        let url = body["result"]["url"]
            .as_str()
            .unwrap()
            .strip_prefix(&format!("http://{addr}"))
            .unwrap()
            .to_owned();
        (url, editor)
    };
    let (edit, editor) = prepare(json!({"contextId":ctx}));
    let definition = json!({"name":"CI","wakeEvent":"build","matchFields":{"status":"failed"},
        "targetRunId":id,"dynamicPrompt":"Inspect {{payload.branch}}"});
    let (other_url, other_editor) = prepare(json!({"contextId":ctx,"project":"Billing"}));
    assert_eq!(post(&other_url, &other_editor, &definition).0, 400);
    let (status, saved) = post(&edit, &editor, &definition);
    assert_eq!(status, 200, "{saved}");
    let (status, other_saved) = post(
        &other_url,
        &other_editor,
        &json!({
            "name":"Billing CI", "wakeEvent":"build", "mode":"",
            "dynamicPrompt":"Inspect","matchFields":{},"targetRunId":null
        }),
    );
    assert_eq!(status, 200, "{other_saved}");
    let other_manifest = PathBuf::from(other_saved["definitionPath"].as_str().unwrap());
    let project_key = crate::path_identity::path_key(other.path());
    let key = git2::Oid::hash_object(git2::ObjectType::Blob, project_key.as_bytes())
        .unwrap()
        .to_string();
    assert!(other_manifest.starts_with(data.path().join("ambient-hooks").join(key)));
    assert!(other_manifest.is_file());
    let token = saved["token"].as_str().unwrap();
    let manifest = PathBuf::from(saved["definitionPath"].as_str().unwrap());
    let dir = manifest.parent().unwrap();
    assert!(manifest.starts_with(data.path().join("ambient-hooks")));
    assert_eq!(manifest.file_name().unwrap(), "hook.json");
    let mut disk: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(disk["wakeEvent"], "build");
    assert_eq!(disk["source"]["type"], "external");
    assert!(disk.get("actions").is_none());
    assert!(disk.get("mode").is_none());
    // Preserve the original project's Hook and event credential across the old SQLite-only format.
    let db = rusqlite::Connection::open(data.path().join("ambient-hooks.sqlite")).unwrap();
    let hook_id = edit.split('/').nth(2).unwrap();
    db.execute(
        "UPDATE hooks SET definition=?1 WHERE id=?2",
        rusqlite::params![definition.to_string(), hook_id],
    )
    .unwrap();
    fs::remove_file(&manifest).unwrap();
    ambient_hooks::restore(data.path(), addr.port()).unwrap();
    assert!(manifest.is_file());
    assert!(db
        .query_row(
            "SELECT definition IS NULL FROM hooks WHERE id=?1",
            [hook_id],
            |row| row.get::<_, bool>(0)
        )
        .unwrap());
    let file_endpoint = edit.replace("/definition", "/file");
    let helper = json!({"path":"scripts/analyze.js","content":"console.log('analysis complete');"});
    assert_eq!(post(&file_endpoint, token, &helper).0, 403);
    assert_eq!(
        post(
            &file_endpoint,
            &editor,
            &json!({"path":"scripts/../../outside","content":"bad"})
        )
        .0,
        400
    );
    assert_eq!(post(&file_endpoint, &editor, &helper).0, 200);
    assert!(dir.join("scripts/analyze.js").is_file());

    // The next delivery reads the edited file; a stale copy in SQLite would still match build.
    disk["mode"] = json!("compile"); // Older files may specify a mode. This target is Direct.
    disk["wakeEvent"] = json!("build.finished");
    disk["actions"] = json!("Run node on {{hook.dir}}/scripts/analyze.js for {{payload.branch}}");
    fs::write(&manifest, serde_json::to_vec(&disk).unwrap()).unwrap();
    let events = edit.replace("/definition", "/events");
    let event =
        json!({"id":"one","type":"build.finished","payload":{"status":"failed","branch":"main"}});
    assert_eq!(post(&events, &editor, &event).0, 403);
    assert_eq!(post(&edit, token, &definition).0, 403);
    let mut skipped = event.clone();
    skipped["type"] = json!("other");
    assert_eq!(post(&events, token, &skipped).1["status"], "ignored");
    let (status, receipt) = post(&events, token, &event);
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(receipt["runId"], id);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (status, replay) = post(&events, token, &event);
        assert_eq!(status, 200);
        if replay["status"] == "submitted" {
            break;
        }
        assert_eq!(replay["status"], "accepted", "{replay}");
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(post(&events, token, &skipped).0, 409);
    let messages = service
        .runtime
        .lock()
        .unwrap()
        .state
        .events
        .iter()
        .filter(|e| {
            matches!(&e.kind,
        EventKind::NodeMessaged {instruction,..} if instruction.contains("Inspect main") && instruction.contains("analyze.js for main") && !instruction.contains("{{hook.dir}}"))
        })
        .count();
    assert_eq!(messages, 1);
    #[cfg(all(
        not(feature = "fixture"),
        any(target_os = "linux", target_os = "macos")
    ))]
    {
        let script_dirs = |repo: &std::path::Path| {
            ambient_hooks::run_script_directories(data.path(), &id, repo.to_str().unwrap()).unwrap()
        };
        let granted = script_dirs(repo);
        assert_eq!(granted, vec![dir.join("scripts").canonicalize().unwrap()]);
        assert!(crate::native::validate_read_only_data_directory(data.path(), &granted[0]).is_ok());
        assert!(crate::native::validate_read_only_data_directory(data.path(), dir).is_err());
        assert!(script_dirs(other.path()).is_empty());
    }
    let runs =
        |repo| post("/api/ambient_hook_runs", "", &json!({"repository":repo})).1["result"].clone();
    assert_eq!(runs(repo), json!([{"runId":id,"name":"CI"}]));
    assert_eq!(runs(other.path()), json!([]));
    assert_eq!(fs::read_dir(repo).unwrap().count(), 0);
    let watch = r#"const fs = require('node:fs');
const env = process.env;
const start = fs.existsSync('starts.log') ? Number(fs.readFileSync('starts.log','utf8')) + 1 : 1;
fs.writeFileSync('starts.log',String(start));
fetch(env.PI_N_HOOK_URL,{method:'POST',headers:{'Content-Type':'application/json',Authorization:'Bearer '+env.PI_N_HOOK_TOKEN},
  body:JSON.stringify({id:'watch-'+start,type:'build.finished',payload:{status:'failed',branch:'watched'}})})
  .then(async r => {if (!r.ok) throw Error(await r.text()); fs.writeFileSync('seen-'+start,env.PI_N_PROJECT);
    if(start!==1) setInterval(()=>{},1000);}).catch(e => {console.error(e); process.exit(1);});"#;
    assert_eq!(
        post(
            &file_endpoint,
            &editor,
            &json!({"path":"scripts/watch.cjs","content":watch})
        )
        .0,
        200
    );
    disk["source"] = json!({"type":"managed","program":"node","script":"scripts/watch.cjs"});
    let (status, response) = post(&edit, &editor, &disk);
    assert_eq!(status, 200, "{response}");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert!(saved.get("mode").is_none());
    let wait_for = |path: PathBuf| {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !path.is_file() {
            assert!(Instant::now() < deadline, "missing {}", path.display());
            thread::sleep(Duration::from_millis(50));
        }
    };
    wait_for(dir.join("seen-2"));
    assert_eq!(
        fs::read_to_string(dir.join("seen-2")).unwrap(),
        repo.to_string_lossy()
    );
    // Saving external mode stops the process; startup restores a managed manifest from disk.
    assert_eq!(post(&edit, &editor, &definition).0, 200);
    fs::write(&manifest, serde_json::to_vec(&disk).unwrap()).unwrap();
    ambient_hooks::restore(data.path(), addr.port()).unwrap();
    wait_for(dir.join("seen-3"));
    ambient_hooks::shutdown(data.path());
    server.unblock();
    worker.join().unwrap();
}

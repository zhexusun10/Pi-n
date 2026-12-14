//! Fixture tests run multiple backends in one process. Each Planner must use
//! its own listener or the headless transport, regardless of concurrent tests.
use super::*;
use std::collections::BTreeMap;

static PORTS: Mutex<BTreeMap<PathBuf, u16>> = Mutex::new(BTreeMap::new());

pub(super) fn port(service: &Arc<Service>) -> Result<Option<u16>, String> {
    let root = service_data_root(service)?;
    Ok(PORTS.lock().unwrap().get(&root).copied())
}

pub(super) struct Listener {
    root: PathBuf,
    server: Arc<tiny_http::Server>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        PORTS.lock().unwrap().remove(&self.root);
        self.server.unblock();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(service: &Arc<Service>, web_root: PathBuf) -> Listener {
    let root = service_data_root(service).unwrap();
    let server = Arc::new(tiny_http::Server::http(("127.0.0.1", 0)).unwrap());
    let port = bound_server_port(&server).unwrap();
    PORTS.lock().unwrap().insert(root.clone(), port);
    let http = server.clone();
    let service = service.clone();
    let worker = thread::spawn(move || {
        while let Ok(request) = http.recv() {
            handle_http_request(request, &service, &web_root, port);
        }
    });
    Listener {
        root,
        server,
        worker: Some(worker),
    }
}

#[test]
fn parallel_fixtures_keep_their_own_planner_transport() {
    use super::service_responsiveness_tests::primary;
    let temp = tempfile::tempdir().unwrap();
    let a = primary(&temp.path().join("a"));
    let b = primary(&temp.path().join("b"));
    let first = start(&a, temp.path().join("web-a"));
    let first_port = bound_server_port(&first.server).unwrap();
    assert_eq!(port(&b).unwrap(), None);
    let second = start(&b, temp.path().join("web-b"));
    let second_port = bound_server_port(&second.server).unwrap();
    assert_eq!(port(&a).unwrap(), Some(first_port));
    assert_eq!(port(&b).unwrap(), Some(second_port));
    drop(first);
    assert_eq!(port(&a).unwrap(), None);
    assert_eq!(port(&b).unwrap(), Some(second_port));
}

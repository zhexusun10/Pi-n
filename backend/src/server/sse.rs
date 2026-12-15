use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

enum RuntimeSignal {
    SnapshotChanged {
        run_id: String,
        version: String,
    },
    PlanningOutputAvailable {
        run_id: String,
        planning_id: String,
    },
    OutputAvailable {
        run_id: String,
        execution_id: String,
        total_bytes: usize,
        settled: bool,
    },
}

const MAX_SSE_SUBSCRIBERS: usize = 8;
type SseSubscriber = (u64, std::sync::mpsc::SyncSender<Vec<u8>>, Arc<AtomicBool>);
static ACTIVE_SSE_CLIENTS: AtomicUsize = AtomicUsize::new(0);
static NEXT_SSE_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);
static SSE_SUBSCRIBERS: OnceLock<Mutex<Vec<SseSubscriber>>> = OnceLock::new();
// One key per changed Run / execution / Planner, not one allocation per chunk.
const MAX_PENDING_KEYS: usize = 1024;
#[derive(Default)]
struct Pending {
    snapshots: BTreeMap<String, String>,
    outputs: BTreeMap<(String, String), (usize, bool)>,
    planning_outputs: BTreeSet<(String, String)>,
    urgent: bool,
    overflow: bool,
}

impl Pending {
    fn len(&self) -> usize {
        self.snapshots.len() + self.outputs.len() + self.planning_outputs.len()
    }

    fn merge(&mut self, signal: RuntimeSignal) {
        if self.overflow { return; }
        match signal {
            RuntimeSignal::SnapshotChanged { run_id, version } => {
                // An empty version invalidates transient activity even when
                // the client already has the latest durable snapshot.
                self.snapshots.entry(run_id)
                    .and_modify(|value| {
                        if !value.is_empty() { value.clone_from(&version); }
                    })
                    .or_insert(version);
            }
            RuntimeSignal::PlanningOutputAvailable { run_id, planning_id } => {
                self.planning_outputs.insert((run_id, planning_id));
            }
            RuntimeSignal::OutputAvailable { run_id, execution_id, total_bytes, settled } => {
                let entry = self.outputs.entry((run_id, execution_id)).or_default();
                entry.0 = entry.0.max(total_bytes);
                entry.1 |= settled;
                self.urgent |= settled;
            }
        }
        if self.len() >= MAX_PENDING_KEYS { self.urgent = true; }
        if self.len() > MAX_PENDING_KEYS { self.overflow = true; }
    }
}

// Rate-limit bursts from the previous dispatch, not from the arrival of
// each new token. After a quiet model wait there is nothing to coalesce.
const SSE_INTERVAL: Duration = Duration::from_millis(45);

fn coalesce_delay(since_dispatch: Option<Duration>) -> Duration {
    SSE_INTERVAL.saturating_sub(since_dispatch.unwrap_or(SSE_INTERVAL))
}

#[derive(Default)]
struct SignalInbox {
    pending: Mutex<Pending>,
    ready: Condvar,
}

impl SignalInbox {
    fn push(&self, signal: RuntimeSignal) {
        let mut batch = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let empty = batch.len() == 0;
        let urgent = batch.urgent;
        batch.merge(signal);
        if empty || (!urgent && batch.urgent) { self.ready.notify_one(); }
    }

    fn take(&self, last_dispatch: Option<Instant>) -> Pending {
        let batch = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let batch = self.ready.wait_while(batch, |p| p.len() == 0).unwrap_or_else(|e| e.into_inner());
        let delay = coalesce_delay(last_dispatch.map(|at| at.elapsed()));
        let (mut batch, _) = self.ready.wait_timeout_while(batch, delay, |p| !p.urgent)
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *batch)
    }
}

fn sse_subscribers() -> &'static Mutex<Vec<SseSubscriber>> {
    SSE_SUBSCRIBERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn signal_inbox() -> Option<&'static SignalInbox> {
    static INBOX: OnceLock<Option<Arc<SignalInbox>>> = OnceLock::new();
    INBOX.get_or_init(|| {
        let inbox = Arc::new(SignalInbox::default());
        let worker = inbox.clone();
        thread::Builder::new().name("pi-n-sse-coalescer".into())
            .spawn(move || run_sse_coalescer(worker)).ok()?;
        Some(inbox)
    }).as_deref()
}

fn enqueue(signal: RuntimeSignal) {
    if let Some(inbox) = signal_inbox() { inbox.push(signal); }
}

fn run_sse_coalescer(inbox: Arc<SignalInbox>) {
    let mut last_dispatch = None;
    loop {
        let Pending { snapshots, outputs, planning_outputs, overflow, .. } = inbox.take(last_dispatch);
        last_dispatch = Some(Instant::now());
        if overflow {
            // Never acknowledge a partial batch. Reconnecting forces the same
            // durable reconciliation as a full per-client queue.
            close_all_sse_subscribers();
            continue;
        }
        let mut payload = Vec::new();
        for (run_id, version) in snapshots {
            let data = serde_json::json!({ "runId": run_id, "version": version });
            payload
                .extend_from_slice(format!("event: snapshot_changed\ndata: {data}\n\n").as_bytes());
        }
        for ((run_id, execution_id), (total_bytes, settled)) in outputs {
            let data = serde_json::json!({
                "runId": run_id,
                "executionId": execution_id,
                "totalBytes": total_bytes,
                "settled": settled,
            });
            payload
                .extend_from_slice(format!("event: output_available\ndata: {data}\n\n").as_bytes());
        }
        for (run_id, planning_id) in planning_outputs {
            let data = serde_json::json!({ "runId": run_id, "planningId": planning_id });
            payload.extend_from_slice(
                format!("event: planning_output_available\ndata: {data}\n\n").as_bytes(),
            );
        }
        if !payload.is_empty() {
            broadcast_sse_bytes(&payload);
        }
    }
}

#[cfg(test)]
#[test]
fn sse_inbox_preserves_background_bash_activity_even_when_a_snapshot_version_is_known() {
    for versions in [["v1", ""], ["", "v1"], ["v1", "v2"]] {
        let mut pending = Pending::default();
        for version in versions {
            pending.merge(RuntimeSignal::SnapshotChanged {
                run_id: "direct".into(), version: version.into(),
            });
        }
        let expected = if versions.contains(&"") { "" } else { "v2" };
        assert_eq!(pending.snapshots["direct"], expected);
    }
}

#[cfg(test)]
#[test]
fn sse_inbox_dispatches_immediately_after_idle_and_limits_bursts() {
    assert_eq!(coalesce_delay(None), Duration::ZERO);
    assert_eq!(coalesce_delay(Some(SSE_INTERVAL * 2)), Duration::ZERO);
    assert_eq!(coalesce_delay(Some(Duration::ZERO)), SSE_INTERVAL);
    assert_eq!(coalesce_delay(Some(Duration::from_millis(40))), Duration::from_millis(5));
}

#[cfg(test)]
#[test]
fn sse_inbox_bounds_distinct_keys_and_keeps_terminal_high_water() {
    let inbox = SignalInbox::default();
    for n in 0..10_000 {
        inbox.push(RuntimeSignal::OutputAvailable {
            run_id: "run".into(), execution_id: "exec".into(), total_bytes: 10_000 - n, settled: n == 1,
        });
    }
    let batch = inbox.take(Some(Instant::now()));
    assert_eq!(batch.len(), 1);
    assert_eq!(batch.outputs.values().next(), Some(&(10_000, true)));
    for n in 0..MAX_PENDING_KEYS * 2 {
        inbox.push(RuntimeSignal::SnapshotChanged { run_id: n.to_string(), version: "1".into() });
    }
    let batch = inbox.take(Some(Instant::now()));
    assert!(batch.overflow && batch.urgent && batch.len() <= MAX_PENDING_KEYS + 1);
    assert_eq!(inbox.pending.lock().unwrap().len(), 0);
}

pub(super) fn notify_planning_output(run_id: &str, planning_id: &str) {
    if ACTIVE_SSE_CLIENTS.load(Ordering::Acquire) == 0 {
        return;
    }
    enqueue(RuntimeSignal::PlanningOutputAvailable {
        run_id: run_id.into(),
        planning_id: planning_id.into(),
    });
}

pub(super) fn notify_hook_activity(id: &str) {
    if ACTIVE_SSE_CLIENTS.load(Ordering::Acquire) != 0 {
        let data = serde_json::json!({"hookId":id});
        broadcast_sse_bytes(format!("event: hook_activity\ndata: {data}\n\n").as_bytes());
    }
}

pub(super) fn notify_hook_runs_changed() {
    broadcast_sse_bytes(b"event: hook_runs_changed\ndata: {}\n\n");
}

fn broadcast_sse_bytes(bytes: &[u8]) {
    let Ok(mut subscribers) = sse_subscribers().lock() else {
        return;
    };
    subscribers.retain(|(_, tx, closed)| {
        if closed.load(Ordering::Acquire) {
            return false;
        }
        match tx.try_send(bytes.to_vec()) {
            Ok(()) => true,
            // A full queue already missed this frame, which may be the only terminal
            // notification for a Run. Drop the subscriber and mark it closed so the
            // reader exits immediately and the browser reconnects.
            Err(std::sync::mpsc::TrySendError::Full(_))
            | Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                closed.store(true, Ordering::Release);
                false
            }
        }
    });
    ACTIVE_SSE_CLIENTS.store(subscribers.len(), Ordering::SeqCst);
}

pub(crate) fn notify_snapshot_changed(run_id: &str, version: &str) {
    if ACTIVE_SSE_CLIENTS.load(Ordering::Acquire) == 0 {
        return;
    }
    enqueue(RuntimeSignal::SnapshotChanged {
        run_id: run_id.to_owned(),
        version: version.to_owned(),
    });
}

pub(crate) fn notify_output_available(
    run_id: &str,
    execution_id: &str,
    total_bytes: usize,
    settled: bool,
) {
    if ACTIVE_SSE_CLIENTS.load(Ordering::Acquire) == 0 {
        return;
    }
    enqueue(RuntimeSignal::OutputAvailable {
        run_id: run_id.to_owned(),
        execution_id: execution_id.to_owned(),
        total_bytes,
        settled,
    });
}

pub(super) fn subscribe_runtime_events() -> SseStreamReceiver {
    use crate::committed::RuntimeNotice;
    crate::committed::subscribe(|notice| match notice {
        RuntimeNotice::Snapshot(run, version) => notify_snapshot_changed(run, version),
        RuntimeNotice::Output(run, id, bytes, settled) => {
            notify_output_available(run, id, bytes, settled)
        }
    });
    let id = NEXT_SSE_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
    let closed = Arc::new(AtomicBool::new(signal_inbox().is_none()));
    let _ = tx.try_send(b": connected\n\n".to_vec());
    if let Ok(mut subscribers) = sse_subscribers().lock() {
        while subscribers.len() >= MAX_SSE_SUBSCRIBERS {
            let (_, oldest_tx, oldest_closed) = subscribers.remove(0);
            oldest_closed.store(true, Ordering::Release);
            let _ = oldest_tx.try_send(Vec::new());
        }
        subscribers.push((id, tx, Arc::clone(&closed)));
        ACTIVE_SSE_CLIENTS.store(subscribers.len(), Ordering::SeqCst);
    }
    SseStreamReceiver {
        rx,
        current: Vec::new(),
        pos: 0,
        subscriber_id: Some(id),
        closed: Some(closed),
    }
}

pub(super) fn close_all_sse_subscribers() {
    if let Ok(mut subscribers) = sse_subscribers().lock() {
        for (_, tx, closed) in subscribers.drain(..) {
            closed.store(true, Ordering::Release);
            let _ = tx.try_send(Vec::new());
        }
        ACTIVE_SSE_CLIENTS.store(0, Ordering::SeqCst);
    }
}

pub(super) struct SseStreamReceiver {
    pub(super) rx: std::sync::mpsc::Receiver<Vec<u8>>,
    pub(super) current: Vec<u8>,
    pub(super) pos: usize,
    pub(super) subscriber_id: Option<u64>,
    pub(super) closed: Option<Arc<AtomicBool>>,
}

impl Drop for SseStreamReceiver {
    fn drop(&mut self) {
        if let Some(id) = self.subscriber_id {
            if let Ok(mut subscribers) = sse_subscribers().lock() {
                subscribers.retain(|(sub_id, _, _)| *sub_id != id);
                ACTIVE_SSE_CLIENTS.store(subscribers.len(), Ordering::SeqCst);
            }
        }
    }
}

impl Read for SseStreamReceiver {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self
            .closed
            .as_ref()
            .is_some_and(|closed| closed.load(Ordering::Acquire))
        {
            return Ok(0);
        }
        if self.pos < self.current.len() {
            let n = (self.current.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        let next = match self.rx.recv_timeout(std::time::Duration::from_secs(15)) {
            Ok(bytes) => {
                if bytes.is_empty()
                    || self
                        .closed
                        .as_ref()
                        .is_some_and(|closed| closed.load(Ordering::Acquire))
                {
                    return Ok(0);
                }
                bytes
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if self
                    .closed
                    .as_ref()
                    .is_some_and(|closed| closed.load(Ordering::Acquire))
                {
                    return Ok(0);
                }
                b": keep-alive\n\n".to_vec()
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
        };
        let n = next.len().min(buf.len());
        buf[..n].copy_from_slice(&next[..n]);
        if n < next.len() {
            self.current = next;
            self.pos = n;
        } else {
            self.current.clear();
            self.pos = 0;
        }
        Ok(n)
    }
}

/// tiny_http's `respond` copies an unknown-length body through an 8 KiB
/// chunk encoder and only flushes the socket after EOF. SSE may remain open
/// indefinitely, so write each HTTP chunk and flush it as soon as it arrives.
/// The caller has already validated the request Host and Origin.
pub(super) fn respond_sse(
    request: tiny_http::Request,
    mut stream: SseStreamReceiver,
    origin: Option<&str>,
    advertise_events: bool,
) -> std::io::Result<()> {
    let chunked = *request.http_version() >= tiny_http::HTTPVersion(1, 1);
    let close = !chunked
        || request.headers().iter().any(|header| {
            header.field.equiv("Connection")
                && header
                    .value
                    .as_str()
                    .split(',')
                    .any(|value| value.trim().eq_ignore_ascii_case("close"))
        });
    let mut writer = request.into_writer();
    let version = if chunked { "HTTP/1.1" } else { "HTTP/1.0" };
    let connection = if close { "close" } else { "keep-alive" };
    write!(
        writer,
        "{version} 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: {connection}\r\nX-Accel-Buffering: no\r\n"
    )?;
    if chunked {
        writer.write_all(b"Transfer-Encoding: chunked\r\n")?;
    }
    write!(
        writer,
        "X-Pi-N-Instance: {}\r\n",
        super::api_transport::instance()
    )?;
    if advertise_events {
        writer.write_all(b"X-Pi-N-Events: 1\r\n")?;
    }
    if let Some(origin) = origin {
        write!(writer, "Access-Control-Allow-Origin: {origin}\r\n")?;
        if advertise_events {
            writer.write_all(
                b"Access-Control-Expose-Headers: X-Pi-N-Events, X-Pi-N-Instance\r\n",
            )?;
        }
    }
    writer.write_all(b"\r\n")?;
    // A new planning request can take time before producing its first event;
    // expose its headers without waiting for any model output.
    writer.flush()?;

    let mut buffer = [0; 8192];
    loop {
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            if chunked {
                writer.write_all(b"0\r\n\r\n")?;
            }
            return writer.flush();
        }
        if chunked {
            write!(writer, "{n:x}\r\n")?;
        }
        writer.write_all(&buffer[..n])?;
        if chunked {
            writer.write_all(b"\r\n")?;
        }
        writer.flush()?;
    }
}

pub(super) fn send_sse_event(
    tx: &std::sync::mpsc::SyncSender<Vec<u8>>,
    event: &str,
    data: &serde_json::Value,
    drop_if_full: bool,
) {
    let mut payload = format!("event: {event}\ndata: {}\n\n", data).into_bytes();
    if drop_if_full {
        let _ = tx.try_send(payload);
        return;
    }
    // Bound blocking wait for control/terminal frames so a permanently stalled
    // TCP client can never hang a planning producer thread forever.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match tx.try_send(payload) {
            Ok(()) | Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return,
            Err(std::sync::mpsc::TrySendError::Full(unsent)) => {
                if std::time::Instant::now() >= deadline {
                    return;
                }
                payload = unsent;
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}

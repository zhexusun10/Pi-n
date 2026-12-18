use super::{manager, ApiError, ApiResult, ErrorCode, WebTerminals, MAX_SESSIONS};
use serde_json::{json, Value};
use std::{
    io::{self, Cursor, Read, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
        Arc,
    },
    time::Duration,
};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
const HEARTBEAT: Duration = Duration::from_secs(10);

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    session_id: String,
    cursor: u64,
}

struct TerminalStream {
    sessions: Vec<Subscription>,
    wake: Arc<SyncSender<()>>,
    ready: Receiver<()>,
    pending: Cursor<Vec<u8>>,
}

impl Drop for TerminalStream {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(in crate::server) fn subscribe(body: Value) -> ApiResult<impl Read> {
    let sessions: Vec<Subscription> = super::super::argument(&body, "sessions")?;
    if sessions.is_empty()
        || sessions.len() > MAX_SESSIONS
        || sessions.iter().enumerate().any(|(i, s)| {
            s.session_id.is_empty()
                || sessions[..i]
                    .iter()
                    .any(|other| other.session_id == s.session_id)
        })
    {
        return Err(ApiError::invalid("Invalid terminal subscriptions"));
    }
    // Leave room for reconnects before a disconnected writer's next heartbeat.
    ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 2 * MAX_SESSIONS).then_some(n + 1)
        })
        .map_err(|_| ApiError::new(ErrorCode::CapacityExceeded, "Too many terminal streams"))?;
    let (tx, ready) = mpsc::sync_channel(1);
    let stream = TerminalStream {
        sessions,
        wake: Arc::new(tx),
        ready,
        pending: Cursor::default(),
    };
    // Register before the initial replay so no output can fall into a gap.
    for session in &stream.sessions {
        if let Ok(sink) = manager().sink(&session.session_id) {
            let mut output = sink.0.lock()?;
            output
                .listeners
                .retain(|listener| listener.strong_count() != 0);
            output.listeners.push(Arc::downgrade(&stream.wake));
        }
    }
    let _ = stream.wake.try_send(());
    Ok(stream)
}

impl TerminalStream {
    // One page per session per pass keeps a noisy shell from starving the rest.
    // No PTY lock is held while writing to the network or waiting for a wakeup.
    fn fill(&mut self) -> io::Result<()> {
        let bytes = self.pending.get_mut();
        bytes.clear();
        for session in &mut self.sessions {
            let id = &session.session_id;
            let mut page = match manager().sink(id) {
                Ok(sink) => {
                    let output = sink
                        .0
                        .lock()
                        .map_err(|_| io::Error::other("Terminal unavailable"))?;
                    if output.cursor == session.cursor && output.exit.is_none() {
                        continue;
                    }
                    WebTerminals::page(&output, session.cursor).ok()
                }
                Err(error) if error.code == ErrorCode::NotFound => None,
                Err(error) => return Err(io::Error::other(error.message)),
            }
            .unwrap_or_else(|| json!({"missing":true}));
            page["sessionId"] = json!(id);
            writeln!(bytes, "data: {page}\n")?;
            if page["missing"] == true || page["exited"] == true {
                session.session_id.clear();
            } else {
                session.cursor = page["cursor"].as_u64().unwrap();
                if page["more"] == true {
                    let _ = self.wake.try_send(());
                }
            }
        }
        self.sessions.retain(|s| !s.session_id.is_empty());
        if bytes.is_empty() {
            bytes.extend_from_slice(b": keepalive\n\n");
        }
        self.pending.set_position(0);
        Ok(())
    }
}

impl Read for TerminalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.position() as usize == self.pending.get_ref().len() {
            if self.sessions.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            match self.ready.recv_timeout(HEARTBEAT) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => self.fill()?,
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        self.pending.read(buf)
    }
}

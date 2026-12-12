//! One timer for acknowledgement deadlines. A timeout is not a rejection and
//! never authorizes resending a message. Exact late evidence may supersede it.
use super::*;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::Instant;

pub(super) enum Target {
    Planner(String),
    Execution(String),
}

struct Deadline {
    service: Weak<Service>,
    run: String,
    target: Target,
    request: String,
    at: Instant,
}

pub(super) fn watch(service: &Arc<Service>, run: &str, target: Target, request: String) {
    static TIMER: OnceLock<SyncSender<Deadline>> = OnceLock::new();
    let timer = TIMER.get_or_init(|| {
        let (tx, rx) = sync_channel::<Deadline>(4096);
        let _ = thread::Builder::new()
            .name("pi-n-receipts".into())
            .spawn(move || {
                for deadline in rx {
                    thread::sleep(deadline.at.saturating_duration_since(Instant::now()));
                    if let Some(service) = deadline.service.upgrade() {
                        expire(&service, &deadline.run, deadline.target, &deadline.request);
                    }
                }
            });
        tx
    });
    // Never block a Run lock on the timer or report a committed send as failed.
    if timer
        .try_send(Deadline {
            service: Arc::downgrade(service),
            run: run.into(),
            target,
            request,
            at: Instant::now() + crate::engine::mailbox::ACK_WINDOW,
        })
        .is_err()
    {
        eprintln!("Cannot schedule Pi acknowledgement check; delivery is still pending");
    }
}

fn expire(service: &Arc<Service>, run: &str, target: Target, request: &str) {
    let execution = match target {
        Target::Planner(id) => {
            return expire_planner_steer_confirmation(service, run, &id, request)
        }
        Target::Execution(id) => id,
    };
    let Ok(mut rt) = service.runtime.lock() else {
        return;
    };
    if rt.state.run_id != run {
        return;
    }
    let submitted = rt.state.events.iter().rev().find_map(|e| match &e.kind {
        EventKind::NodeSteerStatus {
            execution_id,
            request_id,
            ..
        } if execution_id == &execution && request_id == request => Some(false),
        EventKind::Steered {
            execution_id,
            request_id: Some(id),
            ..
        } if execution_id == &execution && id == request => Some(true),
        _ => None,
    });
    if submitted == Some(true) {
        if let Err(error) = rt.emit(EventKind::NodeSteerStatus {
            execution_id: execution,
            request_id: request.into(),
            status: DeliveryStatus::Unknown,
            error: None,
        }) {
            eprintln!("Cannot record Pi acknowledgement timeout: {error}");
        }
    }
}

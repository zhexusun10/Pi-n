//! The event transaction owns lineage and provisional turn evidence. The Run
//! owner seals the final evidence only after planner/driver teardown. Only the
//! file watcher transfers sealed turns to the receiver, in sequence order.
use super::*;
use crate::store::{
    outbox::{Message, Producer},
    Store,
};
use std::time::{Duration, Instant};

const CAUSE: &str = "ambient.input";
const TURN: &str = "ambient.turn";
pub(in crate::server) struct Turns(pub PathBuf);

#[derive(Serialize, Deserialize)]
struct Candidate {
    subscriptions: Vec<(String, String)>,
    needs_log: bool,
    planner_stop: bool,
}

fn input(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::PlanningStarted { .. }
        | EventKind::Created { .. }
        | EventKind::NodeMessaged { .. }
        | EventKind::Invalidated { human: true, .. }
        | EventKind::Steered { .. }
        | EventKind::PlannerSteerSubmitted { .. }
        // A Compile revision can commit without a new PlanningStarted.
        | EventKind::GraphRevised { .. }
        | EventKind::PlannerTurnAborted { .. }
    )
}

impl Producer for Turns {
    fn prepare(&self, state: &Snapshot, kinds: &[EventKind]) -> Result<Vec<Message>, String> {
        let mut messages = Vec::new();
        DISPATCH.with(|slot| {
            if let Some((owner, path)) = slot.borrow().as_ref() {
                if owner == &state.run_id {
                    if let Some(index) = kinds.iter().position(input) {
                        messages.push(Message {
                            index,
                            topic: CAUSE,
                            payload: json!(path).to_string(),
                            replace_pending: false,
                        });
                    }
                }
            }
        });
        if let Some(index) = kinds.iter().rposition(evidence) {
            let repo = kinds[..=index]
                .iter()
                .rev()
                .find_map(EventKind::repository_binding)
                .or_else(|| state.config.as_ref().map(|c| c.repository.as_str()))
                .unwrap_or_default();
            let (subscriptions, needs_log) = changes::subscriptions(&self.0, repo);
            // An empty audience still ends the lineage of a previous input.
            if !subscriptions.is_empty()
                || !messages.is_empty()
                || self.0.join("ambient-hooks.sqlite").is_file()
            {
                let candidate = Candidate {
                    subscriptions,
                    needs_log,
                    // The planner-only stop flag is normally cleared at teardown.
                    planner_stop: matches!(
                        kinds[index],
                        EventKind::PlanningFailed { .. } | EventKind::PlannerTurnAborted { .. }
                    ) && check_planning_cancelled(&state.run_id).is_err(),
                };
                messages.push(Message {
                    index,
                    topic: TURN,
                    payload: serde_json::to_string(&candidate).map_err(|e| e.to_string())?,
                    replace_pending: true,
                });
            }
        }
        Ok(messages)
    }

    fn committed(&self, topic: &str) {
        if topic == CAUSE {
            // A rollback must leave the cause available to the next attempt.
            DISPATCH.with(|slot| slot.take());
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Seal {
    pub repository: String,
    pub status: String,
    pub source_log: Option<(PathBuf, u64)>,
}

impl Seal {
    pub(super) fn capture(
        root: &Path,
        repo: &str,
        state: &Snapshot,
        status: &str,
        needs_log: bool,
    ) -> Self {
        let source_log = needs_log
            .then(|| log_path(root, state))
            .flatten()
            .and_then(|file| {
                let bytes = fs::metadata(&file).ok()?.len();
                Some((file, bytes))
            });
        Self {
            repository: repo.into(),
            status: status.into(),
            source_log,
        }
    }
}

pub(super) fn seal(
    store: &Store,
    root: &Path,
    state: &Snapshot,
    planner_stop: bool,
) -> Result<(), String> {
    let Some((seq, payload)) = store.provisional(&state.run_id, TURN)? else {
        return Ok(());
    };
    seal_candidate(store, root, state, planner_stop, seq, &payload)
}

fn seal_candidate(
    store: &Store,
    root: &Path,
    state: &Snapshot,
    planner_stop: bool,
    seq: i64,
    payload: &[u8],
) -> Result<(), String> {
    // Keep a damaged terminal candidate for per-item quarantine. Never
    // authorize log access based on an unreadable subscription payload.
    let candidate = serde_json::from_slice::<Candidate>(payload);
    let outcome = terminal(
        state,
        planner_stop || candidate.as_ref().is_ok_and(|c| c.planner_stop),
    );
    let encoded = match (outcome, &state.config) {
        (Some((id, status)), Some(config)) if seq == id && !Runtime::active_state(state) => {
            let seal = Seal::capture(
                root,
                &config.repository,
                state,
                status,
                candidate.is_ok_and(|c| c.needs_log),
            );
            Some(serde_json::to_string(&seal).map_err(|e| e.to_string())?)
        }
        _ => None,
    };
    let resolved = store.resolve_outbox(&state.run_id, TURN, seq, encoded.as_deref());
    if !matches!(resolved, Ok(false)) {
        // A frozen seal awaiting retry also needs a wakeup without new input.
        changes::pending(root);
    }
    resolved.map(|_| ())
}

// Only turns present before the server accepted input belong to crash recovery.
// Later candidates are owned by the live planner/driver settlement barrier.
pub(in crate::server) struct Recovery {
    pending: Vec<(String, i64)>,
    retry_at: Instant,
    delay: Duration,
}

pub(in crate::server) fn recover(store: &Store, root: &Path) -> Result<Recovery, String> {
    let mut recovery = Recovery {
        pending: store.unsealed(TURN)?,
        retry_at: Instant::now(),
        delay: Duration::from_secs(1),
    };
    recovery.retry_due(store, root);
    Ok(recovery)
}

impl Recovery {
    pub(in crate::server) fn retry_due(&mut self, store: &Store, root: &Path) {
        if self.pending.is_empty() || Instant::now() < self.retry_at {
            return;
        }
        self.pending.retain(|(run, seq)| {
            if let Err(error) = recover_turn(store, root, run, *seq) {
                eprintln!("Cannot recover Hook turn for {run}:{seq}: {error}");
                return true;
            }
            false
        });
        self.retry_at = Instant::now() + self.delay;
        self.delay = (self.delay * 2).min(Duration::from_secs(60));
    }
}

fn recover_turn(store: &Store, root: &Path, run: &str, expected: i64) -> Result<(), String> {
    let Some((seq, payload)) = store.provisional(run, TURN)? else {
        return Ok(());
    };
    if seq != expected {
        return Ok(());
    }
    let Some(state) = store.load_optional(run)? else {
        return Ok(());
    };
    // Resolve by the same sequence even if the Run advances during replay.
    seal_candidate(store, root, &state, false, seq, &payload)
}

pub(super) fn forward(
    store: &Store,
    db: &Connection,
    limit: usize,
    retained: impl Fn(&str) -> bool,
) -> Result<bool, String> {
    let items = store.deliveries(TURN, limit)?;
    let more = items.len() == limit;
    let mut stalled = BTreeSet::new();
    let mut first_error = None;
    for item in items {
        if !item.run_is_blob && stalled.contains(&item.run) {
            continue;
        }
        let transfer = || -> Result<(), DeliveryError> {
            // Run identities are always written as TEXT. A damaged binary key
            // must not advance the receiver cursor of a same-named real Run.
            if item.run_is_blob {
                return Err(DeliveryError::Invalid("Binary Run identity".into()));
            }
            let run = std::str::from_utf8(&item.run)
                .map_err(|e| DeliveryError::Invalid(e.to_string()))?;
            let seal: Seal = serde_json::from_slice(&item.seal)?;
            let mut candidate: Candidate = serde_json::from_slice(&item.payload)?;
            if item.pending_seal && !store.retry_seal(&item)? {
                return Ok(());
            }
            candidate.subscriptions.retain(|(id, _)| retained(id));
            let Some(paths) = store.context_through(&item, CAUSE)? else {
                return Ok(());
            };
            let mut ancestors = BTreeSet::new();
            for path in paths {
                ancestors.extend(serde_json::from_slice::<Vec<String>>(&path)?);
            }
            // The receiver commits its deduplication cursor with its queue.
            // A failed ACK repeats the same (run, seq), never a later turn.
            enqueue(
                db,
                run,
                item.sequence,
                &seal,
                candidate.subscriptions,
                ancestors,
            )?;
            store.acknowledge(&item, CAUSE)?;
            Ok(())
        };
        if let Err(error) = transfer() {
            let (message, permanent) = match error {
                DeliveryError::Invalid(e) => (e, true),
                DeliveryError::Retry(e) => (e, false),
            };
            store.delivery_failed(&item, CAUSE, &message, permanent)?;
            if permanent {
                eprintln!(
                    "[Pi^n] Quarantined Hook turn {}:{}: {message}",
                    String::from_utf8_lossy(&item.run),
                    item.sequence
                );
            } else {
                stalled.insert(item.run);
                first_error.get_or_insert(message);
            }
        }
    }
    first_error.map_or(Ok(more), Err)
}

#[cfg(test)]
mod tests;

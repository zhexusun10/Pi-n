//! A named historical snapshot is a query, not a request to start a scheduler.
use super::*;
use crate::api_contract::{SnapshotPollRequest, SnapshotPollResponse};
use crate::store::Store;
use serde_json::Value;

// Navigation, Changes prefetch and transcript pages often read the same Run.
// Share just the most recent settled projection per data-directory lease. No
// SQLite handle, live Runtime or transcript text is retained by this cache.
#[derive(Default)]
pub(super) struct HistoryCache(Mutex<Option<Arc<HistorySlot>>>);

struct HistorySlot {
    id: String,
    state: Mutex<Option<Arc<Snapshot>>>,
}

impl HistoryCache {
    pub(super) fn invalidate(&self, id: Option<&str>) {
        let mut last = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if last.as_ref().is_some_and(|slot| id.is_none_or(|id| slot.id == id)) {
            let retired = last.take();
            drop(last);
            drop(retired);
        }
    }

    fn slot(&self, id: &str) -> Arc<HistorySlot> {
        let mut last = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(slot) = last.as_ref().filter(|slot| slot.id == id) {
            return slot.clone();
        }
        let slot = Arc::new(HistorySlot {
            id: id.to_owned(),
            state: Mutex::new(None),
        });
        let retired = last.replace(slot.clone());
        drop(last);
        drop(retired);
        slot
    }
}

fn needs_owner(state: &Snapshot) -> bool {
    Runtime::is_run_active(state)
        || state.phase == "running"
        || state.review_graph.is_some()
        || state.planning.as_ref().is_some_and(|p| p.status.as_deref() == Some("running"))
        || state.executions.iter().any(|e| e.status == "running")
}

pub(super) fn load(reader: &Store, id: &str) -> ApiResult<Snapshot> {
    reader.load_optional(id).map_err(ApiError::internal)?.ok_or_else(ApiError::run_not_found)
}

pub(super) fn revision(reader: &Store, id: &str) -> ApiResult<i64> {
    reader.run_event_revision(id).map_err(ApiError::internal)?.ok_or_else(ApiError::run_not_found)
}

pub(super) fn projection(
    service: &Arc<Service>,
    reader: &Store,
    id: &str,
) -> ApiResult<Arc<Snapshot>> {
    let Some(cache) = history_cache(service) else {
        return load(reader, id).map(Arc::new);
    };
    let slot = cache.slot(id);
    // Only same-Run readers wait for replay. Check visibility and sequence
    // even on a hit; a rename or deletion invalidates all read paths at once.
    let mut cached = slot.state.lock()?;
    if let Some(state) = cached.as_ref() {
        let sequence = revision(reader, id)?;
        if state.events.last().is_some_and(|e| e.sequence == sequence) {
            return Ok(state.clone());
        }
        *cached = None;
    }
    let state = Arc::new(load(reader, id)?);
    if !needs_owner(&state) {
        *cached = Some(state.clone());
    }
    Ok(state)
}

/// A cold request may be routed to the primary only to borrow its data root.
/// Do not queue behind a different conversation's projection lock. Standalone
/// (unregistered) services still check their projection in the handler.
pub(super) fn historical_root(service: &Arc<Service>, id: &str) -> Result<Option<PathBuf>, String> {
    let Some(root) = known_service_root(service).filter(|_| !id.is_empty()) else {
        return Ok(None);
    };
    let live = indexed(&root, id)?.is_some_and(|owner| Arc::ptr_eq(service, &owner));
    Ok((!live).then_some(root))
}

/// Return None for live projections and interrupted Runs that need the normal
/// owner/recovery path. Metadata navigation already has a durable fallback.
pub(super) fn cold_snapshot(
    primary: &Arc<Service>,
    polling: bool,
    body: &Value,
) -> ApiResult<Option<Value>> {
    let metadata = body["detail"] == "metadata";
    if !polling && metadata {
        return Ok(None);
    }
    let Some(id) = body["runId"].as_str().filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let root = service_data_root(primary).map_err(ApiError::internal)?;
    if indexed(&root, id).map_err(ApiError::internal)?.is_some() {
        return Ok(None);
    }
    let reader = Store::open_reader(&root.join("events.sqlite")).map_err(ApiError::internal)?;
    // Use a separate namespace from Runtime's epoch/revision. Never relabel a
    // live delta base or acknowledge a later write with an earlier projection.
    let version = |seq: i64| format!("history:{}:{seq}", api_transport::instance());
    let reply = |version, snapshot| {
        serde_json::to_value(SnapshotPollResponse {
            version,
            snapshot,
            delta: None,
            activity: run_activity(id),
            busy: None,
        })
        .map(Some)
        .map_err(ApiError::internal)
    };
    if polling {
        let poll: SnapshotPollRequest =
            serde_json::from_value(body.clone()).map_err(|e| e.to_string())?;
        if let Some(requested) = poll.version.filter(|v| v.starts_with("history:")) {
            if requested == version(revision(&reader, id)?) {
                return reply(requested, None);
            }
        }
    }
    let state = projection(primary, &reader, id)?;
    // An orphaned writer must still go through serialized crash recovery. Its
    // output can advance without changing the business-event watermark.
    if needs_owner(&state) {
        return Ok(None);
    }
    let snapshot = if metadata {
        snapshot_metadata(&state).map_err(ApiError::internal)?
    } else {
        serde_json::to_value(&*state).map_err(ApiError::internal)?
    };
    if polling {
        let sequence = state.events.last().ok_or_else(ApiError::run_not_found)?.sequence;
        reply(version(sequence), Some(snapshot))
    } else {
        Ok(Some(snapshot))
    }
}

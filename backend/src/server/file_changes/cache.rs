use crate::api_contract::ApiResult;
use crate::{
    file_changes::{
        rank_summary_files, refresh_live_content_versions, FileChangeItem, FileChangeSummary,
    },
    model::Snapshot,
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

// External writes do not advance the Run revision. A short expiry catches
// new paths and rank changes and lets consecutive live polls reuse a scan.
const FRESH_FOR: Duration = Duration::from_secs(3);
const MAX_SCOPES: usize = 16;
const MAX_CACHED_FILES: usize = 100_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Scope {
    pub root: PathBuf,
    pub run: String,
    pub executions: Option<Vec<String>>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum RunRevision {
    Live((uuid::Uuid, u64)),
    Historical { generation: uuid::Uuid, sequence: i64, repairs: i64 },
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Version {
    pub run: RunRevision,
    pub evidence: (u64, u64, u64),
}

pub(super) struct Projection {
    files: Vec<FileChangeItem>,
    totals: FileChangeSummary,
    state: Snapshot,
    pub order: String,
}

impl Projection {
    pub fn new(mut summary: FileChangeSummary, state: Snapshot) -> Self {
        let mut files = std::mem::take(&mut summary.files);
        let order = rank_summary_files(&mut files);
        Self {
            files,
            totals: summary,
            state,
            order,
        }
    }

    pub fn page(&self, offset: usize, limit: usize) -> FileChangeSummary {
        let start = offset.min(self.files.len());
        let end = start.saturating_add(limit).min(self.files.len());
        let mut page = self.totals.clone();
        page.files = self.files[start..end].to_vec();
        // Content-only changes, including edits with identical counts, show
        // up immediately for requested rows even while ranking is cached.
        refresh_live_content_versions(&mut page, &self.state);
        page
    }
}

struct Entry {
    version: Version,
    projected_at: Instant,
    projection: Arc<Projection>,
}

type Slot = Arc<Mutex<Option<Entry>>>;
type Scopes = VecDeque<(Scope, Slot)>;
static SCOPES: OnceLock<Mutex<Scopes>> = OnceLock::new();

fn slot(scope: &Scope) -> Slot {
    let mut scopes = SCOPES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entry = scopes
        .iter()
        .position(|(key, _)| key == scope)
        .and_then(|index| scopes.remove(index))
        .unwrap_or_else(|| (scope.clone(), Arc::new(Mutex::new(None))));
    let slot = Arc::clone(&entry.1);
    scopes.push_back(entry);
    let evicted = (scopes.len() > MAX_SCOPES).then(|| scopes.pop_front());
    drop(scopes);
    drop(evicted);
    slot
}

/// Only readers of the same scope wait for an in-flight rebuild. Filesystem
/// and SQLite work happen outside the registry and Run mutexes.
pub(super) fn get_or_build(
    scope: &Scope,
    version: impl FnOnce() -> Version,
    build: impl FnOnce(&Version) -> ApiResult<Projection>,
) -> ApiResult<Arc<Projection>> {
    get_or_build_at(scope, Instant::now, version, build)
}

fn get_or_build_at(
    scope: &Scope,
    now: impl Fn() -> Instant,
    version: impl FnOnce() -> Version,
    build: impl FnOnce(&Version) -> ApiResult<Projection>,
) -> ApiResult<Arc<Projection>> {
    let slot = slot(scope);
    let mut saved = slot.lock()?;
    let version = version();
    if let Some(entry) = saved.as_ref().filter(|entry| {
        entry.version == version && now().saturating_duration_since(entry.projected_at) < FRESH_FOR
    }) {
        return Ok(Arc::clone(&entry.projection));
    }
    let projection = Arc::new(build(&version)?);
    *saved = (projection.files.len() <= MAX_CACHED_FILES).then(|| Entry {
        version,
        projected_at: now(),
        projection: Arc::clone(&projection),
    });
    Ok(projection)
}

#[cfg(test)]
pub(super) fn expire(scope: &Scope) {
    *slot(scope).lock().unwrap() = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn file_change_projection_reuses_pages_and_rebuilds_on_revision_or_external_expiry() {
        let scope = Scope {
            root: PathBuf::new(),
            run: "projection-cache-test".into(),
            executions: None,
        };
        let start = Instant::now();
        let builds = Cell::new(0);
        let read = |at, revision, repairs| {
            get_or_build_at(
                &scope,
                || at,
                || Version {
                    run: RunRevision::Historical { generation: uuid::Uuid::nil(), sequence: 1, repairs },
                    evidence: (0, 0, revision),
                },
                |_| {
                    builds.set(builds.get() + 1);
                    Ok(Projection::new(
                        FileChangeSummary::default(),
                        Snapshot::default(),
                    ))
                },
            )
            .unwrap()
        };
        let first = read(start, 0, 0);
        assert!(Arc::ptr_eq(&first, &read(start, 0, 0)));
        let repaired = read(start, 0, 1);
        assert!(!Arc::ptr_eq(&first, &repaired));
        assert!(!Arc::ptr_eq(&repaired, &read(start, 1, 1)));
        read(start + FRESH_FOR, 1, 1);
        assert_eq!(builds.get(), 4);
    }
}

//! Read-only workspace conversation search across user-sent messages and
//! agent plain-text replies. Never acquires the Store write lock or holds a
//! Run's Runtime mutex while scanning SQLite or planner logs.
use super::*;
use crate::api_contract::{ConversationSearchMatch, ConversationSearchResponse};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicUsize, Arc, Mutex, OnceLock};
use std::time::SystemTime;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const MAX_QUERY_BYTES: usize = 4096;
const MAX_RETAINED_LINE_BUF_BYTES: usize = 256 * 1024;
const MAX_INDEX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const SNIPPET_BEFORE_CHARS: usize = 48;
const SNIPPET_AFTER_CHARS: usize = 84;
const SNIPPET_MATCH_MAX_CHARS: usize = 160;
const MAX_LOG_FILE_BYTES: u64 = 64 * 1024 * 1024;

fn db_file_id(path: &Path) -> Option<u128> {
    let meta = fs::metadata(path).ok()?;
    crate::workspace_metadata::file_identity(path, &meta)
        .ok()
        .map(|(id, _)| id)
}

struct CachedRunEntry {
    max_sequence: i64,
    data: Option<Arc<RunSearchData>>,
    bytes: usize,
    last_used: u64,
}

struct CachedExecutionTexts {
    run_id: String,
    end_offset: Option<usize>,
    log_bytes: usize,
    data_version: Option<i64>,
    texts: Arc<[String]>,
    bytes: usize,
    last_used: u64,
}

struct CachedPlannerTexts {
    len: u64,
    modified: Option<SystemTime>,
    data_version: Option<i64>,
    texts: Arc<[String]>,
    bytes: usize,
    last_used: u64,
}

struct SearchIndex {
    connection: Connection,
    data_version: Option<i64>,
    heads: Option<crate::store::heads::HeadStamp>,
    max_seq_by_run: HashMap<String, i64>,
    runs: HashMap<String, CachedRunEntry>,
    executions: HashMap<String, CachedExecutionTexts>,
    planners: HashMap<String, CachedPlannerTexts>,
    cached_bytes: usize,
    cache_budget: usize,
    clock: u64,
    cache_hits: u64,
}

impl SearchIndex {
    fn open(db_path: &Path) -> Result<Self, String> {
        let connection = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
        connection
            .busy_timeout(std::time::Duration::from_secs(2))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            connection,
            data_version: None,
            heads: None,
            max_seq_by_run: HashMap::new(),
            runs: HashMap::new(),
            executions: HashMap::new(),
            planners: HashMap::new(),
            cached_bytes: 0,
            cache_budget: MAX_INDEX_CACHE_BYTES,
            clock: 0,
            cache_hits: 0,
        })
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    /// Sync SQLite `PRAGMA data_version` once per search. When unchanged,
    /// settled runs and execution logs require zero SQL queries.
    fn sync_db_version(&mut self) -> Result<bool, String> {
        let version: i64 = self
            .connection
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        if self.data_version == Some(version) {
            return Ok(false);
        }
        // Keep log freshness separate: stdout can change without an event.
        // The stamp and suffix must come from one WAL snapshot. Only publish
        // the new watermark after all rows have been collected successfully.
        let tx = self.connection.unchecked_transaction().map_err(|e| e.to_string())?;
        let stamp = crate::store::heads::head_stamp(&tx)?;
        let after = self.heads.filter(|old| old.epoch == stamp.epoch && old.sequence <= stamp.sequence);
        let mut max_seqs = HashMap::new();
        if self.heads != Some(stamp) {
            let mut stmt = tx.prepare_cached(
                "SELECT run_id,last_sequence FROM run_heads WHERE last_sequence>?1
                 AND run_id NOT IN (SELECT run_id FROM deleted_runs)",
            ).map_err(|e| e.to_string())?;
            let mut rows = stmt.query([after.map_or(0, |old| old.sequence)]).map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let run_id: String = row.get(0).map_err(|e| e.to_string())?;
                let seq: i64 = row.get(1).map_err(|e| e.to_string())?;
                max_seqs.insert(run_id, seq);
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        let repaired = self.heads.is_some_and(|old| old.repairs != stamp.repairs);
        self.heads = Some(stamp);
        self.data_version = Some(version);
        if after.is_some() {
            self.max_seq_by_run.extend(max_seqs);
            return Ok(true);
        }
        // A reset (e.g. deleting an older Run) needs reconciliation, but only
        // against one row per remaining Run, never the historical event log.
        let stale_runs: Vec<String> = self
            .runs
            .keys()
            .filter(|id| repaired || !max_seqs.contains_key(*id))
            .cloned()
            .collect();
        for id in stale_runs {
            if let Some(removed) = self.runs.remove(&id) {
                self.cached_bytes = self.cached_bytes.saturating_sub(removed.bytes);
                if let Some(data) = removed.data.as_deref() {
                    for (planning_id, _) in &data.planning_ids {
                        if let Some(removed_planner) = self.planners.remove(planning_id) {
                            self.cached_bytes =
                                self.cached_bytes.saturating_sub(removed_planner.bytes);
                        }
                    }
                }
            }
        }
        let stale_execs: Vec<String> = self
            .executions
            .iter()
            .filter(|(_, entry)| !max_seqs.contains_key(&entry.run_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale_execs {
            if let Some(removed) = self.executions.remove(&id) {
                self.cached_bytes = self.cached_bytes.saturating_sub(removed.bytes);
            }
        }
        self.max_seq_by_run = max_seqs;
        Ok(true)
    }

    // A matcher may hold an Arc across another reader's index refresh. An
    // in-place repair can replace that text without changing the last sequence.
    fn run_revision(&self, run_id: &str) -> Option<(i64, i64)> {
        Some((*self.max_seq_by_run.get(run_id)?, self.heads?.repairs))
    }

    fn run_data(&mut self, run_id: &str) -> Result<Option<Arc<RunSearchData>>, String> {
        let Some(&max_seq) = self.max_seq_by_run.get(run_id) else {
            return Ok(None);
        };
        let tick = self.next_tick();
        if let Some(entry) = self.runs.get_mut(run_id) {
            if entry.max_sequence == max_seq {
                self.cache_hits = self.cache_hits.wrapping_add(1);
                entry.last_used = tick;
                return Ok(entry.data.clone());
            }
        }
        let data = load_run_search_data(&self.connection, run_id)?.map(Arc::new);
        let bytes = data.as_ref().map_or(0, |data| data.approx_bytes())
            + run_id.len()
            + std::mem::size_of::<CachedRunEntry>();
        if bytes > self.cache_budget {
            if let Some(previous) = self.runs.remove(run_id) {
                self.cached_bytes = self.cached_bytes.saturating_sub(previous.bytes);
            }
            return Ok(data);
        }
        if let Some(prev) = self.runs.insert(
            run_id.to_string(),
            CachedRunEntry {
                max_sequence: max_seq,
                data: data.clone(),
                bytes,
                last_used: tick,
            },
        ) {
            self.cached_bytes = self.cached_bytes.saturating_sub(prev.bytes);
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);
        self.evict_if_needed();
        Ok(data)
    }

    fn execution_texts(
        &mut self,
        run_id: &str,
        execution_id: &str,
        end_offset: Option<usize>,
    ) -> Arc<[String]> {
        let tick = self.next_tick();
        // A different workspace, user-only query or interrupted warmup may
        // already have observed this DB version without checking this log.
        // Freshness belongs to each entry, not the most recent query.
        let fast_hit = self.executions.get(execution_id).is_some_and(|entry| {
            entry.run_id == run_id
                && entry.end_offset == end_offset
                && entry.data_version == self.data_version
        });
        if fast_hit {
            self.cache_hits = self.cache_hits.wrapping_add(1);
            if let Some(entry) = self.executions.get_mut(execution_id) {
                entry.last_used = tick;
            }
            return self
                .executions
                .get(execution_id)
                .map(|entry| Arc::clone(&entry.texts))
                .unwrap_or_default();
        }

        let log_bytes = query_execution_log_bytes(&self.connection, run_id, execution_id);
        let cache_hit = self.executions.get(execution_id).is_some_and(|entry| {
            entry.run_id == run_id
                && entry.end_offset == end_offset
                && entry.log_bytes == log_bytes
        });
        if cache_hit {
            self.cache_hits = self.cache_hits.wrapping_add(1);
            if let Some(entry) = self.executions.get_mut(execution_id) {
                entry.last_used = tick;
                entry.data_version = self.data_version;
            }
            return self
                .executions
                .get(execution_id)
                .map(|entry| Arc::clone(&entry.texts))
                .unwrap_or_default();
        }

        let texts: Vec<String> = if log_bytes == 0 {
            Vec::new()
        } else {
            extract_execution_assistant_texts(&self.connection, run_id, execution_id, end_offset)
                .into_iter()
                .map(|t| normalize_whitespace(&t))
                .filter(|t| !t.is_empty())
                .collect()
        };
        let bytes = texts.iter().map(String::capacity).sum::<usize>()
            + texts.len() * std::mem::size_of::<String>()
            + execution_id.len()
            + run_id.len()
            + std::mem::size_of::<CachedExecutionTexts>();
        let texts: Arc<[String]> = texts.into();
        let result = Arc::clone(&texts);
        if bytes > self.cache_budget {
            if let Some(previous) = self.executions.remove(execution_id) {
                self.cached_bytes = self.cached_bytes.saturating_sub(previous.bytes);
            }
            return result;
        }
        if let Some(prev) = self.executions.insert(
            execution_id.to_string(),
            CachedExecutionTexts {
                run_id: run_id.to_string(),
                end_offset,
                log_bytes,
                data_version: self.data_version,
                texts,
                bytes,
                last_used: tick,
            },
        ) {
            self.cached_bytes = self.cached_bytes.saturating_sub(prev.bytes);
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);
        self.evict_if_needed();
        result
    }

    fn planner_texts(
        &mut self,
        planning_root: &Path,
        planning_id: &str,
        check_disk: bool,
    ) -> Arc<[String]> {
        let tick = self.next_tick();
        if !check_disk
            && self.planners.get(planning_id).is_some_and(|entry| {
                entry.data_version == self.data_version
            })
        {
            self.cache_hits = self.cache_hits.wrapping_add(1);
            if let Some(entry) = self.planners.get_mut(planning_id) {
                entry.last_used = tick;
            }
            return self
                .planners
                .get(planning_id)
                .map(|entry| Arc::clone(&entry.texts))
                .unwrap_or_default();
        }

        if !is_valid_planning_id(planning_id) {
            return Arc::default();
        }
        let candidate = planning_root.join(planning_id).join("planner.jsonl");
        let Ok(Some(path)) = crate::path_safety::real_child_path(planning_root, &candidate, true)
        else {
            return Arc::default();
        };
        let Ok(meta) = fs::metadata(&path) else {
            return Arc::default();
        };
        let len = meta.len();
        let modified = meta.modified().ok();
        let cache_hit = self
            .planners
            .get(planning_id)
            .is_some_and(|entry| entry.len == len && entry.modified == modified);
        if cache_hit {
            self.cache_hits = self.cache_hits.wrapping_add(1);
            if let Some(entry) = self.planners.get_mut(planning_id) {
                entry.last_used = tick;
                entry.data_version = self.data_version;
            }
            return self
                .planners
                .get(planning_id)
                .map(|entry| Arc::clone(&entry.texts))
                .unwrap_or_default();
        }

        let texts: Vec<String> = if len == 0 || len > MAX_LOG_FILE_BYTES {
            Vec::new()
        } else {
            extract_planner_assistant_texts_from_path(&path)
                .into_iter()
                .map(|t| normalize_whitespace(&t))
                .filter(|t| !t.is_empty())
                .collect()
        };
        let bytes = texts.iter().map(String::capacity).sum::<usize>()
            + texts.len() * std::mem::size_of::<String>()
            + planning_id.len()
            + std::mem::size_of::<CachedPlannerTexts>();
        let texts: Arc<[String]> = texts.into();
        let result = Arc::clone(&texts);
        if bytes > self.cache_budget {
            if let Some(previous) = self.planners.remove(planning_id) {
                self.cached_bytes = self.cached_bytes.saturating_sub(previous.bytes);
            }
            return result;
        }
        if let Some(prev) = self.planners.insert(
            planning_id.to_string(),
            CachedPlannerTexts {
                len,
                modified,
                data_version: self.data_version,
                texts,
                bytes,
                last_used: tick,
            },
        ) {
            self.cached_bytes = self.cached_bytes.saturating_sub(prev.bytes);
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);
        self.evict_if_needed();
        result
    }

    fn evict_if_needed(&mut self) {
        if self.cached_bytes <= self.cache_budget {
            return;
        }
        let target = self.cache_budget / 2;
        enum Key {
            Run(String),
            Execution(String),
            Planner(String),
        }
        let mut entries: Vec<_> = self
            .runs
            .iter()
            .map(|(key, entry)| (entry.last_used, Key::Run(key.clone())))
            .chain(
                self.executions
                    .iter()
                    .map(|(key, entry)| (entry.last_used, Key::Execution(key.clone()))),
            )
            .chain(
                self.planners
                    .iter()
                    .map(|(key, entry)| (entry.last_used, Key::Planner(key.clone()))),
            )
            .collect();
        entries.sort_unstable_by_key(|(used, _)| *used);
        for (_, key) in entries {
            // Hysteresis must not discard the final hot entry when it still
            // fits the hard budget, even if it exceeds the half-budget target.
            if self.cached_bytes <= target || (self.cached_bytes <= self.cache_budget
                && self.runs.len() + self.executions.len() + self.planners.len() == 1) {
                break;
            }
            let bytes = match key {
                Key::Run(key) => self.runs.remove(&key).map(|entry| entry.bytes),
                Key::Execution(key) => self.executions.remove(&key).map(|entry| entry.bytes),
                Key::Planner(key) => self.planners.remove(&key).map(|entry| entry.bytes),
            };
            self.cached_bytes = self.cached_bytes.saturating_sub(bytes.unwrap_or(0));
        }
    }
}

type SearchIndexSlot = (Option<u128>, Arc<Mutex<SearchIndex>>, Arc<AtomicUsize>);
static SEARCH_INDEXES: OnceLock<Mutex<HashMap<PathBuf, SearchIndexSlot>>> = OnceLock::new();

fn search_index_entry_for(
    db_path: &Path,
) -> Result<(Arc<Mutex<SearchIndex>>, Arc<AtomicUsize>), String> {
    let current_id = db_file_id(db_path);
    {
        let mut map = SEARCH_INDEXES
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?;
        if let Some((saved_id, existing, waiting)) = map.get(db_path) {
            if current_id.is_some() && *saved_id == current_id {
                return Ok((existing.clone(), waiting.clone()));
            }
            // Drop the stale connection before opening the replacement SQLite file
            // so old WAL/SHM locks are released first.
            drop(map.remove(db_path));
        }
    }
    let opened = Arc::new(Mutex::new(SearchIndex::open(db_path)?));
    let waiting = Arc::new(AtomicUsize::new(0));
    let mut map = SEARCH_INDEXES
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    if let Some((saved_id, existing, existing_waiting)) = map.get(db_path) {
        if current_id.is_some() && *saved_id == current_id {
            return Ok((existing.clone(), existing_waiting.clone()));
        }
    }
    map.insert(
        db_path.to_path_buf(),
        (current_id, opened.clone(), waiting.clone()),
    );
    Ok((opened, waiting))
}

#[cfg(test)]
fn search_index_for(db_path: &Path) -> Result<Arc<Mutex<SearchIndex>>, String> {
    search_index_entry_for(db_path).map(|(index, _)| index)
}

fn query_execution_log_bytes(connection: &Connection, run_id: &str, execution_id: &str) -> usize {
    let Ok(mut stmt) = connection.prepare_cached(
        "SELECT offset, bytes FROM execution_logs WHERE execution_id = ?1 AND run_id = ?2 ORDER BY offset DESC LIMIT 1",
    ) else {
        return 0;
    };
    stmt.query_row(params![execution_id, run_id], |row| {
        Ok((row.get::<_, usize>(0)?, row.get::<_, usize>(1)?))
    })
    .optional()
    .ok()
    .flatten()
    .and_then(|(offset, bytes)| offset.checked_add(bytes))
    .unwrap_or(0)
}

#[cfg(test)]
fn forget_search_index(db_path: &Path) {
    if let Some(map) = SEARCH_INDEXES.get() {
        map.lock().unwrap().remove(db_path);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoleFilter {
    All,
    User,
    Assistant,
}

impl RoleFilter {
    fn from_opt(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("all") => Ok(Self::All),
            Some("user") => Ok(Self::User),
            Some("assistant") => Ok(Self::Assistant),
            Some(other) => Err(format!("Invalid search role filter: {other}")),
        }
    }

    fn includes_user(self) -> bool {
        matches!(self, Self::All | Self::User)
    }

    fn includes_assistant(self) -> bool {
        matches!(self, Self::All | Self::Assistant)
    }
}

pub(super) fn search_conversations(
    body: &serde_json::Value,
    service: &Arc<Service>,
) -> Result<ConversationSearchResponse, String> {
    let repository: String = argument(body, "repository")?;
    let raw_query: String = argument(body, "query")?;
    if raw_query.len() > MAX_QUERY_BYTES {
        return Err("Search query is too long".into());
    }
    let role_filter = RoleFilter::from_opt(body.get("role").and_then(serde_json::Value::as_str))?;
    let limit = body
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .map(|v| usize::try_from(v).unwrap_or(MAX_LIMIT).clamp(1, MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT);

    let warm = body
        .get("warm")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let normalized_query = normalize_whitespace(&raw_query);
    if repository.trim().is_empty() || (!warm && normalized_query.is_empty()) {
        return Ok(ConversationSearchResponse {
            query: normalized_query,
            matches: Vec::new(),
            total_matches: 0,
            matched_conversations: 0,
            truncated: false,
        });
    }

    let root = match super::known_service_root(service) {
        Some(root) => root,
        None => service
            .runtime
            .lock()
            .map_err(|error| error.to_string())?
            .root
            .clone(),
    };
    if warm && normalized_query.is_empty() {
        warm_workspace_index(&root, &repository)?;
        return Ok(ConversationSearchResponse {
            query: String::new(),
            matches: Vec::new(),
            total_matches: 0,
            matched_conversations: 0,
            truncated: false,
        });
    }
    search_workspace_root(&root, &repository, &normalized_query, role_filter, limit)
}

struct ActiveQueryGuard(Arc<AtomicUsize>);

impl ActiveQueryGuard {
    fn acquire(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ActiveQueryGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

// Canonicalizing a different repository can require multiple filesystem
// calls. Resolve each spelling once per request, never across path changes.
fn workspace_summaries(db: &Path, repository: &str) -> Result<Vec<crate::store::ConversationSummary>, String> {
    let catalog = crate::store::conversation_summaries(db)?;
    let mut bindings = HashMap::<String, bool>::new();
    Ok(catalog.conversations.into_iter().filter(|summary| {
        if let Some(matched) = bindings.get(&summary.repository) { return *matched; }
        let matched = crate::path_identity::same_repository_binding(&summary.repository, repository);
        bindings.insert(summary.repository.clone(), matched);
        matched
    }).collect())
}

fn warm_workspace_index(root: &Path, repository: &str) -> Result<(), String> {
    let db_path = root.join("events.sqlite");
    if !db_path.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let workspace_runs = workspace_summaries(&db_path, repository)?;
    if workspace_runs.is_empty() {
        return Ok(());
    }
    let (index_arc, waiting) = search_index_entry_for(&db_path)?;
    let query_waiting = || waiting.load(Ordering::Acquire) > 0;
    let db_changed = {
        if query_waiting() {
            return Ok(());
        }
        let mut index = index_arc.lock().map_err(|e| e.to_string())?;
        index.sync_db_version()?
    };
    let planning_root = root.join("planning").canonicalize().ok();
    for summary in &workspace_runs {
        if query_waiting() {
            break;
        }
        let mut index = index_arc.lock().map_err(|e| e.to_string())?;
        let Some(run_data) = index.run_data(&summary.run_id)? else {
            continue;
        };
        let check_disk = db_changed || summary.has_live_writers();
        warm_run_logs(&mut index, &summary.run_id, &run_data, planning_root.as_deref(), check_disk, query_waiting);
    }
    Ok(())
}

fn warm_run_logs(
    index: &mut SearchIndex,
    run_id: &str,
    data: &RunSearchData,
    planning_root: Option<&Path>,
    check_disk: bool,
    mut query_waiting: impl FnMut() -> bool,
) {
    for exec in &data.executions {
        if query_waiting() {
            return;
        }
        index.execution_texts(run_id, &exec.execution_id, exec.end_offset);
    }
    if let Some(root) = planning_root {
        for (planning_id, _) in &data.planning_ids {
            if query_waiting() {
                return;
            }
            index.planner_texts(root, planning_id, check_disk);
        }
    }
}

/// A foreground query borrows the shared SQLite connection for one cache
/// operation at a time. Only immutable Arcs escape into the matching loop.
struct SearchRead<'a> {
    index: &'a Mutex<SearchIndex>,
    started: Option<std::time::Instant>,
    wait: std::time::Duration,
    lookups: u64,
    hits: u64,
    bytes: usize,
}

impl<'a> SearchRead<'a> {
    fn new(index: &'a Mutex<SearchIndex>) -> Self {
        Self { index, started: crate::trace_enabled().then(std::time::Instant::now),
            wait: Default::default(), lookups: 0, hits: 0, bytes: 0 }
    }

    fn read<T>(&mut self, f: impl FnOnce(&mut SearchIndex) -> T) -> Result<T, String> {
        let start = self.started.map(|_| std::time::Instant::now());
        let mut index = self.index.lock().map_err(|e| e.to_string())?;
        let Some(start) = start else { return Ok(f(&mut index)) };
        self.wait += start.elapsed();
        let (clock, hits) = (index.clock, index.cache_hits);
        let value = f(&mut index);
        self.lookups += index.clock.wrapping_sub(clock);
        self.hits += index.cache_hits.wrapping_sub(hits);
        self.bytes = index.cached_bytes;
        Ok(value)
    }
}

fn search_workspace_root(
    root: &Path,
    repository: &str,
    normalized_query: &str,
    role_filter: RoleFilter,
    limit: usize,
) -> Result<ConversationSearchResponse, String> {
    let db_path = root.join("events.sqlite");
    if !db_path.try_exists().map_err(|e| e.to_string())? {
        return Ok(ConversationSearchResponse {
            query: normalized_query.to_string(),
            matches: Vec::new(),
            total_matches: 0,
            matched_conversations: 0,
            truncated: false,
        });
    }

    let workspace_runs = workspace_summaries(&db_path, repository)?;

    if workspace_runs.is_empty() {
        return Ok(ConversationSearchResponse {
            query: normalized_query.to_string(),
            matches: Vec::new(),
            total_matches: 0,
            matched_conversations: 0,
            truncated: false,
        });
    }

    let (index_arc, waiting) = search_index_entry_for(&db_path)?;
    let _active_query = ActiveQueryGuard::acquire(waiting);
    let mut query = SearchRead::new(&index_arc);
    let db_changed = query.read(SearchIndex::sync_db_version)??;

    let query_lower = normalized_query.to_lowercase();
    let query_is_caseless = is_caseless_query(&query_lower);
    let planning_root = root.join("planning").canonicalize().ok();

    let mut matches = Vec::new();
    let mut truncated = false;
    for summary in &workspace_runs {
        let Some(hit) = first_run_match(
            &mut query, planning_root.as_deref(), summary, &query_lower,
            query_is_caseless, role_filter, db_changed || summary.has_live_writers(),
        )? else { continue };
        // One result per conversation. Probe only until the first omitted hit.
        if matches.len() == limit {
            truncated = true;
            break;
        }
        matches.push(hit);
    }
    if let Some(started) = query.started {
        eprintln!("[Pi^n] [Search] lookups={} hits={} cache_bytes={} wait_us={} search_us={}",
            query.lookups, query.hits, query.bytes, query.wait.as_micros(), started.elapsed().as_micros());
    }
    let total_matches = matches.len();
    let matched_conversations = total_matches;
    Ok(ConversationSearchResponse {
        query: normalized_query.to_string(),
        matches,
        total_matches,
        matched_conversations,
        truncated,
    })
}

#[derive(Clone)]
struct UserMessageRecord {
    text: String,
    source_kind: &'static str,
    node: Option<String>,
    execution_id: Option<String>,
    timestamp: Option<u64>,
}

#[derive(Clone)]
struct ExecSearchTarget {
    execution_id: String,
    source_kind: &'static str,
    node: Option<String>,
    end_offset: Option<usize>,
    timestamp: Option<u64>,
}

#[derive(Clone)]
struct RunSearchData {
    user_messages: Vec<UserMessageRecord>,
    planning_ids: Vec<(String, Option<u64>)>,
    executions: Vec<ExecSearchTarget>,
}

impl RunSearchData {
    fn approx_bytes(&self) -> usize {
        self.user_messages
            .iter()
            .map(|m| {
                m.text.capacity()
                    + m.node.as_ref().map_or(0, String::capacity)
                    + m.execution_id.as_ref().map_or(0, String::capacity)
            })
            .sum::<usize>()
            + self.user_messages.capacity() * std::mem::size_of::<UserMessageRecord>()
            + self
                .planning_ids
                .iter()
                .map(|(id, _)| id.capacity())
                .sum::<usize>()
            + self.planning_ids.capacity() * std::mem::size_of::<(String, Option<u64>)>()
            + self
                .executions
                .iter()
                .map(|e| e.execution_id.capacity() + e.node.as_ref().map_or(0, String::capacity))
                .sum::<usize>()
            + self.executions.capacity() * std::mem::size_of::<ExecSearchTarget>()
    }
}

struct RawUserCandidate {
    sequence: i64,
    text: String,
    node: Option<String>,
    execution_id: Option<String>,
    request_id: Option<String>,
    timestamp: Option<u64>,
    is_planner: bool,
    is_edit: bool,
}

struct PlannerEditRecord {
    sequence: i64,
    old_instruction: String,
    first_turn: bool,
}

struct PlanningGoalRecord {
    sequence: i64,
    planning_id: String,
    goal: String,
    timestamp: u64,
}

struct PlanningOrderEntry {
    sequence: i64,
    planning_id: String,
    timestamp: Option<u64>,
}

struct EditRecord {
    sequence: i64,
    target: String,
    from_event_sequence: i64,
    from_execution_id: String,
    from_output_offset: Option<usize>,
}

fn load_run_search_data(
    connection: &Connection,
    run_id: &str,
) -> Result<Option<RunSearchData>, String> {
    let mut statement = connection
        .prepare_cached(
            "SELECT sequence, timestamp, planning_id, nested_planning_id,
                CASE WHEN json_valid(payload) THEN json_remove(payload,
                    '$.images','$.output','$.execution.output','$.execution.metrics','$.metrics')
                ELSE NULL END
             FROM events
             WHERE run_id = ?1
             ORDER BY sequence ASC",
        )
        .map_err(|e| e.to_string())?;

    let mut rows = statement.query(params![run_id]).map_err(|e| e.to_string())?;
    let mut state = Snapshot {
        run_id: run_id.to_string(),
        ..Default::default()
    };

    let mut first_prompt_ts: Option<u64> = None;
    let mut initial_planning_id: Option<String> = None;
    let mut planning_order: Vec<PlanningOrderEntry> = Vec::new();
    let mut seen_planning_ids: HashSet<String> = HashSet::new();
    let mut review_planning_ids: HashSet<String> = HashSet::new();
    let mut planning_goals: Vec<PlanningGoalRecord> = Vec::new();
    let mut seen_planning_goals: HashSet<String> = HashSet::new();
    let mut withdrawn_sequences: HashSet<i64> = HashSet::new();
    let mut inactive_planner_requests: HashSet<String> = HashSet::new();
    let mut planner_edits: Vec<PlannerEditRecord> = Vec::new();
    let mut edits: Vec<EditRecord> = Vec::new();
    let mut fresh_restarts: HashMap<String, i64> = HashMap::new();
    let mut candidates: Vec<RawUserCandidate> = Vec::new();

    let mut record_planning_id = |id: &str, seq: i64, ts: u64| {
        if !id.is_empty() && seen_planning_ids.insert(id.to_string()) {
            planning_order.push(PlanningOrderEntry {
                sequence: seq,
                planning_id: id.to_string(),
                timestamp: Some(ts),
            });
        }
    };

    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let sequence: i64 = row.get(0).map_err(|e| e.to_string())?;
        let timestamp: u64 = row.get(1).map_err(|e| e.to_string())?;
        let col_planning_id: Option<String> = row.get(2).map_err(|e| e.to_string())?;
        let col_nested_planning_id: Option<String> = row.get(3).map_err(|e| e.to_string())?;
        let payload: Option<String> = row.get(4).map_err(|e| e.to_string())?;

        if let Some(id) = col_planning_id.as_deref() {
            record_planning_id(id, sequence, timestamp);
        }
        if let Some(id) = col_nested_planning_id.as_deref() {
            record_planning_id(id, sequence, timestamp);
        }

        let Some(kind) = payload
            .as_deref()
            .and_then(|raw| serde_json::from_str::<EventKind>(raw).ok())
        else {
            return Ok(None);
        };

        match &kind {
            EventKind::PlanningStarted { goal, planning, .. } => {
                if first_prompt_ts.is_none() {
                    first_prompt_ts = Some(timestamp);
                }
                if initial_planning_id.is_none() {
                    initial_planning_id = Some(planning.planning_id.clone());
                }
                record_planning_id(&planning.planning_id, sequence, timestamp);
                let turn_goal = planning
                    .goal
                    .as_deref()
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or(goal.as_str());
                if seen_planning_goals.insert(planning.planning_id.clone())
                    && !turn_goal.trim().is_empty()
                {
                    planning_goals.push(PlanningGoalRecord {
                        sequence,
                        planning_id: planning.planning_id.clone(),
                        goal: turn_goal.to_string(),
                        timestamp,
                    });
                }
            }
            EventKind::Created {
                planning_id,
                planning,
                ..
            } => {
                if first_prompt_ts.is_none() {
                    first_prompt_ts = Some(timestamp);
                }
                if let Some(id) = planning_id.as_deref() {
                    if initial_planning_id.is_none() {
                        initial_planning_id = Some(id.to_string());
                    }
                    record_planning_id(id, sequence, timestamp);
                }
                if let Some(summary) = planning.as_ref() {
                    if initial_planning_id.is_none() {
                        initial_planning_id = Some(summary.planning_id.clone());
                    }
                    record_planning_id(&summary.planning_id, sequence, timestamp);
                }
            }
            EventKind::PlannerReviewStarted { planning }
            | EventKind::PlannerReviewFinished { planning, .. } => {
                review_planning_ids.insert(planning.planning_id.clone());
                record_planning_id(&planning.planning_id, sequence, timestamp);
            }
            EventKind::GraphRevised {
                planning_id,
                planning,
                ..
            } => {
                record_planning_id(planning_id, sequence, timestamp);
                record_planning_id(&planning.planning_id, sequence, timestamp);
                if let Some(goal) = planning.goal.as_deref() {
                    if seen_planning_goals.insert(planning.planning_id.clone()) && !goal.trim().is_empty() {
                        planning_goals.push(PlanningGoalRecord {
                            sequence,
                            planning_id: planning.planning_id.clone(),
                            goal: goal.to_string(),
                            timestamp,
                        });
                    }
                }
            }
            EventKind::PlannerTurnAborted { planning }
            | EventKind::PlanningFailed { planning }
            | EventKind::PlannerWorkspaceSelected { planning } => {
                record_planning_id(&planning.planning_id, sequence, timestamp);
                if let Some(goal) = planning.goal.as_deref() {
                    if seen_planning_goals.insert(planning.planning_id.clone()) && !goal.trim().is_empty() {
                        planning_goals.push(PlanningGoalRecord {
                            sequence,
                            planning_id: planning.planning_id.clone(),
                            goal: goal.to_string(),
                            timestamp,
                        });
                    }
                }
            }
            EventKind::PlannerSteerSubmitted {
                planning_id,
                request_id,
                instruction,
                ..
            } => {
                record_planning_id(planning_id, sequence, timestamp);
                candidates.push(RawUserCandidate {
                    sequence,
                    text: instruction.clone(),
                    node: None,
                    execution_id: None,
                    request_id: Some(request_id.clone()),
                    timestamp: Some(timestamp),
                    is_planner: true,
                    is_edit: false,
                });
            }
            EventKind::PlannerSteerStatus {
                request_id, status, ..
            } => {
                if matches!(status.as_str(), "withdrawn" | "failed") {
                    inactive_planner_requests.insert(request_id.clone());
                }
            }
            EventKind::PlannerConversationEdited {
                old_instruction,
                instruction,
                first_turn,
                ..
            } => {
                planner_edits.push(PlannerEditRecord {
                    sequence,
                    old_instruction: old_instruction.clone(),
                    first_turn: *first_turn,
                });
                if !first_turn {
                    candidates.push(RawUserCandidate {
                        sequence,
                        text: instruction.clone(),
                        node: None,
                        execution_id: None,
                        request_id: None,
                        timestamp: Some(timestamp),
                        is_planner: true,
                        is_edit: true,
                    });
                }
            }
            EventKind::ConversationBranched { execution_id, opening_timestamp, .. } => {
                first_prompt_ts = opening_timestamp.or(first_prompt_ts);
                // Imported follow-ups live only in the fork's immutable Pi transcript.
                // Ordinary worker prompts must never become searchable human input.
                visit_execution_lines(connection, run_id, execution_id, None, |line| {
                    if !line.contains("\"user\"") { return; }
                    let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else { return };
                    let Some(text) = crate::session_branch::user_text(&entry) else { return };
                    candidates.push(RawUserCandidate {
                        sequence, text, node: Some("task".into()), execution_id: Some(execution_id.clone()),
                        request_id: None, timestamp: entry["message"]["timestamp"].as_u64(),
                        is_planner: false, is_edit: false,
                    });
                });
            }
            EventKind::Started {
                execution,
                fresh_restart,
                ..
            } => {
                if *fresh_restart {
                    fresh_restarts.insert(execution.node.clone(), sequence);
                }
            }
            EventKind::SteersWithdrawn {
                message_sequences, ..
            } => {
                withdrawn_sequences.extend(message_sequences.iter().copied());
            }
            EventKind::Steered {
                execution_id,
                node,
                instruction,
                ..
            } => {
                candidates.push(RawUserCandidate {
                    sequence,
                    text: instruction.clone(),
                    node: Some(node.clone()),
                    execution_id: Some(execution_id.clone()),
                    request_id: None,
                    timestamp: Some(timestamp),
                    is_planner: false,
                    is_edit: false,
                });
            }
            EventKind::NodeMessaged {
                node, instruction, ..
            } => {
                candidates.push(RawUserCandidate {
                    sequence,
                    text: instruction.clone(),
                    node: Some(node.clone()),
                    execution_id: None,
                    request_id: None,
                    timestamp: Some(timestamp),
                    is_planner: false,
                    is_edit: false,
                });
            }
            EventKind::Invalidated {
                target,
                instruction,
                human,
                ..
            } => {
                if *human {
                    candidates.push(RawUserCandidate {
                        sequence,
                        text: instruction.clone(),
                        node: Some(target.clone()),
                        execution_id: None,
                        request_id: None,
                        timestamp: Some(timestamp),
                        is_planner: false,
                        is_edit: false,
                    });
                }
            }
            EventKind::ConversationEdited {
                target,
                instruction,
                from_execution_id,
                from_event_sequence,
                from_output_offset,
                first_turn,
                ..
            } => {
                edits.push(EditRecord {
                    sequence,
                    target: target.clone(),
                    from_event_sequence: *from_event_sequence,
                    from_execution_id: from_execution_id.clone(),
                    from_output_offset: *from_output_offset,
                });
                if !first_turn || state.plan_type.as_deref() != Some("serial") {
                    candidates.push(RawUserCandidate {
                        sequence,
                        text: instruction.clone(),
                        node: Some(target.clone()),
                        execution_id: None,
                        request_id: None,
                        timestamp: Some(timestamp),
                        is_planner: false,
                        is_edit: true,
                    });
                }
            }
            _ => {}
        }

        let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::model::apply(
                &mut state,
                &Event {
                    sequence,
                    timestamp,
                    kind,
                },
            );
        }))
        .is_ok();
        if !applied {
            return Ok(None);
        }
        state.events.clear();
        state.run_metrics = None;
    }

    let is_serial = state.plan_type.as_deref() == Some("serial");

    // Resolve abandoned Planner sequence ranges `[start, edit_seq)` caused by
    // `PlannerConversationEdited` so replaced Planner branches are excluded.
    let mut abandoned_planner_ranges: Vec<(i64, i64)> = Vec::new();
    for pedit in &planner_edits {
        if pedit.first_turn {
            abandoned_planner_ranges.push((i64::MIN, pedit.sequence));
            continue;
        }
        let target_clean = clean_user_message(&pedit.old_instruction);
        if target_clean.is_empty() {
            continue;
        }
        let goal_start = planning_goals
            .iter()
            .rev()
            .find(|g| g.sequence < pedit.sequence && clean_user_message(&g.goal) == target_clean)
            .map(|g| g.sequence);
        let steer_start = candidates
            .iter()
            .rev()
            .find(|c| {
                c.is_planner
                    && c.sequence < pedit.sequence
                    && clean_user_message(&c.text) == target_clean
            })
            .map(|c| c.sequence);
        let start = match (goal_start, steer_start) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(start_seq) = start {
            abandoned_planner_ranges.push((start_seq, pedit.sequence));
        }
    }
    let is_abandoned_planner_seq = |seq: i64| -> bool {
        abandoned_planner_ranges
            .iter()
            .any(|&(start, end)| seq >= start && seq < end)
    };

    // Build user messages list (chronological; searched newest-first).
    let mut user_messages: Vec<UserMessageRecord> = Vec::new();
    let initial_goal = clean_user_message(&state.graph.original_goal);
    if !initial_goal.is_empty() {
        user_messages.push(UserMessageRecord {
            text: initial_goal,
            source_kind: if is_serial { "serial" } else { "planner" },
            node: None,
            execution_id: None,
            timestamp: first_prompt_ts,
        });
    }

    // Add follow-up planner goals (excluding the initial planning turn,
    // abandoned edited branches, and automated background reviews).
    for record in &planning_goals {
        if initial_planning_id.as_deref() == Some(record.planning_id.as_str())
            || review_planning_ids.contains(&record.planning_id)
            || is_abandoned_planner_seq(record.sequence)
        {
            continue;
        }
        let cleaned = clean_user_message(&record.goal);
        if !cleaned.is_empty() {
            user_messages.push(UserMessageRecord {
                text: cleaned,
                source_kind: "planner",
                node: None,
                execution_id: None,
                timestamp: Some(record.timestamp),
            });
        }
    }

    // Add non-withdrawn, active-branch user steers / follow-ups / edits.
    for cand in candidates {
        if withdrawn_sequences.contains(&cand.sequence) {
            continue;
        }
        if cand.is_planner {
            if cand
                .request_id
                .as_deref()
                .is_some_and(|id| inactive_planner_requests.contains(id))
            {
                continue;
            }
            if is_abandoned_planner_seq(cand.sequence) {
                continue;
            }
        }
        if let Some(node) = cand.node.as_deref() {
            // Drop turns superseded by a later fresh restart on the same node.
            if let Some(&restart_seq) = fresh_restarts.get(node) {
                if cand.sequence < restart_seq {
                    continue;
                }
            }
            // Drop turns replaced by a later ConversationEdited on the same node.
            let replaced = edits.iter().any(|edit| {
                edit.target == node
                    && cand.sequence < edit.sequence
                    && cand.sequence >= edit.from_event_sequence
            });
            if replaced {
                continue;
            }
            // For serial conversations, first_turn ConversationEdited updates
            // `state.graph.original_goal`, which we already included above.
            if is_serial && cand.is_edit && clean_user_message(&cand.text) == clean_user_message(&state.graph.original_goal) {
                continue;
            }
        }
        let cleaned = clean_user_message(&cand.text);
        if cleaned.is_empty() {
            continue;
        }
        let (source_kind, node_out) = if cand.is_planner {
            ("planner", None)
        } else if is_serial {
            ("serial", None)
        } else if cand
            .node
            .as_deref()
            .is_some_and(|n| n == "merger" || n.starts_with("merge:"))
        {
            ("merger", cand.node)
        } else {
            ("node", cand.node)
        };
        user_messages.push(UserMessageRecord {
            text: cleaned,
            source_kind,
            node: node_out,
            execution_id: cand.execution_id,
            timestamp: cand.timestamp,
        });
    }

    // Compute retained log prefixes for superseded executions referenced by
    // active ConversationEdited anchors.
    let mut retained_prefixes: HashMap<String, usize> = HashMap::new();
    for edit in &edits {
        if let Some(&restart_seq) = fresh_restarts.get(&edit.target) {
            if edit.sequence < restart_seq {
                continue;
            }
        }
        if let Some(offset) = edit.from_output_offset.filter(|&o| o > 0) {
            retained_prefixes
                .entry(edit.from_execution_id.clone())
                .and_modify(|existing| *existing = (*existing).min(offset))
                .or_insert(offset);
        }
    }

    let superseded: HashSet<&str> = state
        .superseded_execution_ids
        .iter()
        .map(String::as_str)
        .collect();

    let mut executions: Vec<ExecSearchTarget> = Vec::new();
    for exec in &state.executions {
        let end_offset = if superseded.contains(exec.id.as_str()) {
            match retained_prefixes.get(&exec.id).copied() {
                Some(offset) => Some(offset),
                None => continue,
            }
        } else {
            None
        };
        let (source_kind, node) = if is_serial {
            ("serial", None)
        } else {
            ("node", Some(exec.node.clone()))
        };
        executions.push(ExecSearchTarget {
            execution_id: exec.id.clone(),
            source_kind,
            node,
            end_offset,
            timestamp: exec.completed_at.or(Some(exec.started_at)),
        });
    }
    for merger in &state.mergers {
        let end_offset = if superseded.contains(merger.id.as_str()) {
            match retained_prefixes.get(&merger.id).copied() {
                Some(offset) => Some(offset),
                None => continue,
            }
        } else {
            None
        };
        executions.push(ExecSearchTarget {
            execution_id: merger.id.clone(),
            source_kind: "merger",
            node: Some(merger.node.clone()),
            end_offset,
            timestamp: merger.completed_at.or(Some(merger.started_at)),
        });
    }
    // Newest executions first.
    executions.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

    // Also include snapshot-level planning_id if not already seen.
    let mut active_planning_ids: Vec<(String, Option<u64>)> = planning_order
        .into_iter()
        .filter(|entry| !is_abandoned_planner_seq(entry.sequence))
        .map(|entry| (entry.planning_id, entry.timestamp))
        .collect();
    if let Some(id) = state.planning_id.as_deref() {
        if !id.is_empty() && !seen_planning_ids.contains(id) {
            active_planning_ids.push((id.to_string(), first_prompt_ts));
        }
    }

    // Pre-normalize user messages once when indexing so search keystrokes avoid
    // repeating whitespace normalization on every query.
    for msg in &mut user_messages {
        msg.text = normalize_whitespace(&msg.text);
    }
    user_messages.retain(|m| !m.text.is_empty());

    Ok(Some(RunSearchData {
        user_messages,
        planning_ids: active_planning_ids,
        executions,
    }))
}

fn first_run_match(
    query: &mut SearchRead<'_>,
    planning_root: Option<&Path>,
    summary: &crate::store::ConversationSummary,
    query_lower: &str,
    query_is_caseless: bool,
    role_filter: RoleFilter,
    check_planner_disk: bool,
) -> Result<Option<ConversationSearchMatch>, String> {
    let run = &summary.run_id;
    let (data, revision) = query.read(|index| {
        (index.run_data(run), index.run_revision(run))
    })?;
    let Some(run_data) = data? else { return Ok(None) };
    // Another reader may observe an edit or deletion between two lookups.
    // Never repopulate that index using the old conversation's log ranges.
    let current = |index: &SearchIndex| index.run_revision(run) == revision;
    let find = |role: &str, source_kind: &str, node: Option<&str>, execution_id: Option<&str>,
                timestamp: Option<u64>, normalized_text: &str| {
        let (snippet_before, snippet_match, snippet_after) =
            find_match_snippet_normalized(normalized_text, query_lower, query_is_caseless)?;
        Some(ConversationSearchMatch {
            run_id: summary.run_id.clone(),
            conversation_title: summary.title.clone(),
            plan_type: summary.plan_type.clone(),
            role: role.to_string(),
            source_kind: source_kind.to_string(),
            node: node.map(str::to_owned),
            execution_id: execution_id.map(str::to_owned),
            snippet_before,
            snippet_match,
            snippet_after,
            timestamp,
        })
    };

    if role_filter.includes_user() {
        for msg in run_data.user_messages.iter().rev() {
            if let Some(hit) = find("user", msg.source_kind, msg.node.as_deref(),
                msg.execution_id.as_deref(), msg.timestamp, &msg.text) {
                return Ok(query.read(|index| current(index))?.then_some(hit));
            }
        }
    }

    if !role_filter.includes_assistant() { return Ok(None); }

    // Each log is pinned only while matching its text, outside the index lock.
    for exec in &run_data.executions {
        let Some(texts) = query.read(|index| current(index).then(|| {
            index.execution_texts(run, &exec.execution_id, exec.end_offset)
        }))? else { return Ok(None) };
        for text in texts.iter().rev() {
            if let Some(hit) = find("assistant", exec.source_kind, exec.node.as_deref(),
                Some(&exec.execution_id), exec.timestamp, text) {
                return Ok(query.read(|index| current(index))?.then_some(hit));
            }
        }
    }

    // Search Planner logs (`planner.jsonl` only; never `partition.jsonl`).
    if let Some(planning_root) = planning_root {
        for (planning_id, ts) in run_data.planning_ids.iter().rev() {
            let Some(texts) = query.read(|index| current(index).then(|| {
                index.planner_texts(planning_root, planning_id, check_planner_disk)
            }))? else { return Ok(None) };
            for text in texts.iter().rev() {
                if let Some(hit) = find("assistant", "planner", None, None, *ts, text) {
                    return Ok(query.read(|index| current(index))?.then_some(hit));
                }
            }
        }
    }
    Ok(None)
}

fn extract_planner_assistant_texts_from_path(path: &Path) -> Vec<String> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut extractor = AssistantTextExtractor::default();
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let Ok(read) = reader.read_until(b'\n', &mut buf) else {
            break;
        };
        if read == 0 {
            break;
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        let line = String::from_utf8_lossy(&buf);
        extractor.push_line(&line);
        if buf.capacity() > MAX_RETAINED_LINE_BUF_BYTES {
            buf = Vec::new();
        }
    }
    extractor.finish()
}

fn extract_execution_assistant_texts(
    connection: &Connection,
    run_id: &str,
    execution_id: &str,
    end_offset: Option<usize>,
) -> Vec<String> {
    let mut extractor = AssistantTextExtractor::default();
    visit_execution_lines(connection, run_id, execution_id, end_offset, |line| extractor.push_line(line));
    extractor.finish()
}

fn visit_execution_lines(
    connection: &Connection,
    run_id: &str,
    execution_id: &str,
    end_offset: Option<usize>,
    mut visit: impl FnMut(&str),
) {
    let Ok(mut statement) = connection.prepare_cached(
        "SELECT offset, text FROM execution_logs WHERE execution_id = ?1 AND run_id = ?2 ORDER BY offset ASC",
    ) else { return };
    let Ok(mut rows) = statement.query(params![execution_id, run_id]) else { return };

    let mut pending_line = String::new();

    while let Ok(Some(row)) = rows.next() {
        let Ok(offset) = row.get::<_, usize>(0) else {
            break;
        };
        if let Some(limit) = end_offset {
            if offset >= limit {
                break;
            }
        }
        let Ok(chunk) = row.get::<_, String>(1) else {
            break;
        };
        let slice = match end_offset {
            Some(limit) if offset.saturating_add(chunk.len()) > limit => {
                let mut take = limit - offset;
                while take > 0 && !chunk.is_char_boundary(take) {
                    take -= 1;
                }
                &chunk[..take]
            }
            _ => chunk.as_str(),
        };

        let mut start = 0;
        for (idx, _) in slice.match_indices('\n') {
            if pending_line.is_empty() {
                visit(&slice[start..idx]);
            } else {
                pending_line.push_str(&slice[start..idx]);
                visit(&pending_line);
                if pending_line.capacity() > MAX_RETAINED_LINE_BUF_BYTES {
                    pending_line = String::new();
                } else {
                    pending_line.clear();
                }
            }
            start = idx + 1;
        }
        if start < slice.len() {
            pending_line.push_str(&slice[start..]);
        }
    }
    if !pending_line.is_empty() {
        visit(&pending_line);
    }
}

/// Stateful streaming extractor for agent plain-text replies from Pi JSONL
/// logs. Mirrors `src/services/transcriptParser.ts` while strictly discarding
/// thinking blocks, tool calls, tool results, stderr, system errors, and raw
/// process output.
#[derive(Default)]
struct AssistantTextExtractor {
    results: Vec<String>,
    streamed_text: String,
    in_tag_thinking: bool,
    in_final_response: bool,
    final_response_suppressed: bool,
    final_response_buf: String,
    turn_has_assistant_text: bool,
}

impl AssistantTextExtractor {
    fn push_line(&mut self, raw_line: &str) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() && !self.in_final_response {
            return;
        }

        if self.in_final_response {
            if trimmed.starts_with('{') && trimmed.contains("\"pi_n_planning_source\"") {
                if let Ok(event) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    if event["type"].as_str() == Some("pi_n_planning_source") {
                        self.flush_final_response();
                        self.flush_streamed();
                        self.in_final_response = false;
                        self.final_response_suppressed = false;
                        self.in_tag_thinking = false;
                        return;
                    }
                }
            }
            if !self.final_response_suppressed {
                if !self.final_response_buf.is_empty() {
                    self.final_response_buf.push('\n');
                }
                self.final_response_buf.push_str(raw_line);
            }
            return;
        }

        if !trimmed.starts_with('{') {
            if is_final_response_marker(trimmed) {
                self.flush_streamed();
                self.final_response_suppressed = self.turn_has_assistant_text;
                self.in_final_response = true;
            }
            return;
        }

        // Fast pre-filter: skip tool calls, tool results, thinking deltas,
        // compaction, turn_end, agent_end, and lifecycle frames without JSON parsing.
        let maybe_relevant = trimmed.contains("\"message_end\"")
            || trimmed.contains("\"message_start\"")
            || trimmed.contains("\"text_delta\"")
            || trimmed.contains("\"pi_n_planning_source\"")
            || trimmed.contains("\"type\":\"message\"")
            || trimmed.contains("\"type\": \"message\"");
        if !maybe_relevant {
            return;
        }

        let Ok(event) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            return;
        };
        let Some(event_type) = event.get("type").and_then(serde_json::Value::as_str) else {
            return;
        };

        match event_type {
            "pi_n_planning_source" => {
                self.flush_streamed();
                self.in_tag_thinking = false;
                self.in_final_response = false;
                self.final_response_suppressed = false;
            }
            "message_start" => {
                let role = event["message"]["role"].as_str();
                if role == Some("user") {
                    self.flush_streamed();
                    self.turn_has_assistant_text = false;
                    self.in_tag_thinking = false;
                } else if role == Some("assistant") {
                    self.flush_streamed();
                    self.in_tag_thinking = false;
                }
            }
            "message_update" => {
                if event["assistantMessageEvent"]["type"].as_str() == Some("text_delta") {
                    if let Some(delta) = event["assistantMessageEvent"]["delta"].as_str() {
                        append_non_thinking_delta(
                            delta,
                            &mut self.in_tag_thinking,
                            &mut self.streamed_text,
                        );
                    }
                }
            }
            "message_end" => {
                self.in_tag_thinking = false;
                let message = &event["message"];
                if message["role"].as_str() == Some("assistant") {
                    let extracted = extract_assistant_message_text(message);
                    if !extracted.is_empty() {
                        self.streamed_text.clear();
                        self.turn_has_assistant_text = true;
                        self.results.push(extracted);
                    } else {
                        self.flush_streamed();
                    }
                } else if message["role"].as_str() == Some("user") {
                    self.turn_has_assistant_text = false;
                }
            }
            "message" => {
                let message = &event["message"];
                if message["role"].as_str() == Some("assistant") {
                    let extracted = extract_assistant_message_text(message);
                    if !extracted.is_empty() {
                        self.turn_has_assistant_text = true;
                        self.results.push(extracted);
                    }
                } else if message["role"].as_str() == Some("user") {
                    self.turn_has_assistant_text = false;
                }
            }
            _ => {}
        }
    }

    fn flush_streamed(&mut self) {
        if !self.streamed_text.trim().is_empty() {
            let text = std::mem::take(&mut self.streamed_text).trim().to_string();
            self.turn_has_assistant_text = true;
            self.results.push(text);
        } else {
            self.streamed_text.clear();
        }
    }

    fn flush_final_response(&mut self) {
        if !self.final_response_buf.trim().is_empty() {
            let raw = std::mem::take(&mut self.final_response_buf);
            let stripped = strip_inline_thinking_tags(&raw);
            if !stripped.trim().is_empty() {
                self.turn_has_assistant_text = true;
                self.results.push(stripped.trim().to_string());
            }
        } else {
            self.final_response_buf.clear();
        }
    }

    fn finish(mut self) -> Vec<String> {
        self.flush_streamed();
        self.flush_final_response();
        self.results
    }
}

fn is_final_response_marker(trimmed: &str) -> bool {
    if trimmed == "── Final response ──" {
        return true;
    }
    if !trimmed.contains('\u{001b}') {
        return false;
    }
    let cleaned = strip_ansi_sgr(trimmed);
    cleaned.trim() == "── Final response ──"
}

fn strip_ansi_sgr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{001b}' && chars.peek() == Some(&'[') {
            chars.next();
            while let Some(&next) = chars.peek() {
                chars.next();
                if next == 'm' {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_assistant_message_text(message: &serde_json::Value) -> String {
    let Some(parts) = message.get("content").and_then(serde_json::Value::as_array) else {
        return String::new();
    };
    let mut combined = String::new();
    for part in parts {
        if part.get("type").and_then(serde_json::Value::as_str) == Some("text") {
            if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                combined.push_str(text);
            }
        }
    }
    let stripped = strip_inline_thinking_tags(&combined);
    stripped.trim().to_string()
}

fn append_non_thinking_delta(delta: &str, in_thinking: &mut bool, out: &mut String) {
    crate::compact_transcript::visit_inline_text(delta, in_thinking, |part, thinking| {
        if !thinking { out.push_str(part); }
    });
}

fn strip_inline_thinking_tags(text: &str) -> String {
    if !text.contains("<think>") && !text.contains("<thought>") {
        return text.to_string();
    }
    let mut in_thinking = false;
    let mut out = String::with_capacity(text.len());
    append_non_thinking_delta(text, &mut in_thinking, &mut out);
    out
}

/// Remove attached file XML payloads, managed attachment path mentions, and
/// internal steer markers from stored user message text so only the user's own
/// message text is searched.
fn clean_user_message(raw: &str) -> String {
    let mut text = raw.trim();

    // Strip trailing `<pi-n-steer-id>...</pi-n-steer-id>` if present.
    if let Some(idx) = text.rfind("<pi-n-steer-id>") {
        if text[idx..].ends_with("</pi-n-steer-id>") {
            text = text[..idx].trim_end();
        }
    }

    // Strip leading `[@node]` prefix if present.
    if let Some(rest) = text.strip_prefix("[@") {
        if let Some(close) = rest.find(']') {
            text = rest[close + 1..].trim_start();
        }
    }

    // Strip `<file name="...">...</file>` blocks and managed attachment mentions.
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after_open) = rest.strip_prefix("<file name=\"") {
            if let Some(close_tag) = after_open.find("</file>") {
                rest = &after_open[close_tag + "</file>".len()..];
                rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
                continue;
            }
        }
        if rest.starts_with('@')
            && (out.is_empty() || out.chars().last().is_some_and(char::is_whitespace))
        {
            if let Some(consumed) = match_managed_attachment_mention(rest) {
                rest = &rest[consumed..];
                rest = rest.trim_start_matches([' ', '\t']);
                continue;
            }
        }
        let next_pos = next_special_offset(rest);
        if next_pos == 0 {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            out.push_str(&rest[..next_pos]);
            rest = &rest[next_pos..];
        }
    }
    out.trim().to_string()
}

fn next_special_offset(text: &str) -> usize {
    let file_pos = text.find("<file name=\"");
    let at_pos = text.find('@');
    match (file_pos, at_pos) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => text.len(),
    }
}

fn match_managed_attachment_mention(text: &str) -> Option<usize> {
    let after_at = text.strip_prefix('@')?;
    let (path, consumed) = if let Some(quoted) = after_at.strip_prefix('"') {
        let mut escaped = false;
        let mut end = None;
        for (idx, ch) in quoted.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                end = Some(idx);
                break;
            } else if ch == '\n' || ch == '\r' {
                return None;
            }
        }
        let end = end?;
        (&quoted[..end], 1 + 1 + end + 1)
    } else {
        let end = after_at
            .find(char::is_whitespace)
            .unwrap_or(after_at.len());
        (&after_at[..end], 1 + end)
    };
    if is_managed_attachment_path(path) {
        Some(consumed)
    } else {
        None
    }
}

fn is_managed_attachment_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let Some((_, after_marker)) = normalized.split_once("/attachment-inputs/") else {
        return false;
    };
    let mut segments = after_marker.split('/');
    let Some(first) = segments.next() else {
        return false;
    };
    let Some(second) = segments.next() else {
        return false;
    };
    if uuid::Uuid::parse_str(first).is_err() {
        return false;
    }
    match segments.next() {
        None => !second.is_empty() && second != "." && second != "..",
        Some(filename) => {
            segments.next().is_none()
                && uuid::Uuid::parse_str(second).is_ok()
                && !filename.is_empty()
                && filename != "."
                && filename != ".."
        }
    }
}

fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(4096));
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_caseless_query(query_lower: &str) -> bool {
    query_lower
        .chars()
        .all(|ch| !ch.is_alphabetic() || ch.to_lowercase().eq(ch.to_uppercase()))
}

fn find_case_insensitive_range(
    haystack: &str,
    needle_lower: &str,
    query_is_caseless: bool,
) -> Option<(usize, usize)> {
    if needle_lower.is_empty() || haystack.is_empty() {
        return None;
    }
    // Fast path 1: pure caseless queries (e.g. Chinese/CJK, digits, symbols)
    // match directly with SIMD str::find and zero allocations.
    if query_is_caseless {
        let start = haystack.find(needle_lower)?;
        return Some((start, start + needle_lower.len()));
    }
    // Fast path 2: pure ASCII queries scan UTF-8 bytes directly with zero allocations.
    if needle_lower.is_ascii() {
        // Keep the allocation-free path bounded. A long repeated prefix with
        // a mismatch at the end otherwise compares N * query_length bytes.
        if needle_lower.len() > 32 {
            return haystack
                .to_ascii_lowercase()
                .find(needle_lower)
                .map(|start| (start, start + needle_lower.len()));
        }
        let needle_bytes = needle_lower.as_bytes();
        let hay_bytes = haystack.as_bytes();
        if needle_bytes.len() > hay_bytes.len() {
            return None;
        }
        return hay_bytes
            .windows(needle_bytes.len())
            .position(|window| window.eq_ignore_ascii_case(needle_bytes))
            .map(|start| (start, start + needle_bytes.len()));
    }

    // Whole-string lowercasing handles contextual forms such as Greek final
    // sigma. Walk only to the hit to recover original UTF-8 boundaries; a map
    // for every byte used to consume up to 16 times the message's memory.
    let lower = haystack.to_lowercase();
    let pos = lower.find(needle_lower)?;
    let end = pos + needle_lower.len();
    let mut lowered_offset = 0;
    let mut start = None;
    for (orig_start, ch) in haystack.char_indices() {
        let next = lowered_offset + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if lowered_offset <= pos && pos < next {
            start = Some(orig_start);
        }
        if next >= end {
            return Some((start?, orig_start + ch.len_utf8()));
        }
        lowered_offset = next;
    }
    None
}

#[cfg(test)]
fn find_match_snippet(text: &str, query_lower: &str) -> Option<(String, String, String)> {
    let normalized = normalize_whitespace(text);
    find_match_snippet_normalized(&normalized, query_lower, is_caseless_query(query_lower))
}

fn find_match_snippet_normalized(
    normalized: &str,
    query_lower: &str,
    query_is_caseless: bool,
) -> Option<(String, String, String)> {
    let (match_start, match_end) =
        find_case_insensitive_range(normalized, query_lower, query_is_caseless)?;

    // Build prefix snippet (~SNIPPET_BEFORE_CHARS chars before match_start) in O(SNIPPET_BEFORE_CHARS).
    let prefix_full = &normalized[..match_start];
    let snippet_before = match prefix_full.char_indices().rev().nth(SNIPPET_BEFORE_CHARS) {
        Some((prev_byte, prev_ch)) => {
            let start_byte = prev_byte + prev_ch.len_utf8();
            let slice = prefix_full[start_byte..].trim_start();
            format!("…{slice}")
        }
        None => prefix_full.to_string(),
    };

    // Keep matched text intact (cap only if extraordinarily long).
    let matched_slice = &normalized[match_start..match_end];
    let snippet_match = match matched_slice.char_indices().nth(SNIPPET_MATCH_MAX_CHARS) {
        Some((end_byte, _)) => format!("{}…", &matched_slice[..end_byte]),
        None => matched_slice.to_string(),
    };

    // Build suffix snippet (~SNIPPET_AFTER_CHARS chars after match_end) in O(SNIPPET_AFTER_CHARS).
    let suffix_full = &normalized[match_end..];
    let snippet_after = match suffix_full.char_indices().nth(SNIPPET_AFTER_CHARS) {
        Some((end_byte, _)) => {
            let slice = suffix_full[..end_byte].trim_end();
            format!("{slice}…")
        }
        None => suffix_full.to_string(),
    };

    Some((snippet_before, snippet_match, snippet_after))
}

#[cfg(test)]
mod tests;

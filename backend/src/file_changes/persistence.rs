//! A coherent cache snapshot is captured briefly, then merged and saved without
//! the process-wide cache lock. The caller still owns its Run lifecycle lock.
use super::*;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct CacheSnapshot {
    executions: BTreeMap<String, Vec<FileChangeSummary>>,
    planning: BTreeMap<String, FileChangeSummary>,
    publication: Option<FileChangeSummary>,
}

impl CacheSnapshot {
    pub(super) fn capture(cache: &FileChangesCache, run: &str) -> Self {
        let mut captured = Self::default();
        let live = cache.live.for_run(run);
        let frozen = cache.frozen.for_run(run);
        for (execution, summary) in cache.log_changes.for_run(run).into_iter().flatten() {
            let durable = Self::durable_summary(summary, live.and_then(|live| live.get(execution)));
            // Frozen bash rows describe the log part only; they replace its
            // unverified claims so a restart keeps the verified history.
            let durable = match frozen.and_then(|frozen| frozen.get(execution)) {
                Some(rows) => super::bash_verify::apply_frozen(&durable, rows),
                None => durable,
            };
            captured
                .executions
                .insert(execution.clone(), vec![durable]);
        }
        // Preserve log-then-Git order so Git keeps precedence on merge.
        for (execution, summary) in cache.git_changes.for_run(run).into_iter().flatten() {
            captured
                .executions
                .entry(execution.clone())
                .or_default()
                .push(summary.clone());
        }
        let planning_live = cache.planning_live.for_run(run);
        for (id, summary) in cache.planning_changes.for_run(run).into_iter().flatten() {
            captured.planning.insert(
                id.clone(),
                Self::durable_summary(summary, planning_live.and_then(|live| live.get(id))),
            );
        }
        captured.publication = cache.publication_changes.get(run).cloned();
        captured
    }

    fn durable_summary(
        summary: &FileChangeSummary,
        live: Option<&ChangeAccumulator>,
    ) -> FileChangeSummary {
        // A sibling can save while this process still has in-flight tools.
        // Persist only confirmed changes; pending overlays are live UI state,
        // not evidence that may become permanent if the backend crashes.
        live.map_or_else(
            || summary.clone(),
            |acc| {
                FileChangeSummary::from_files(
                    acc.committed.values().cloned().collect(),
                    false,
                    None,
                )
            },
        )
    }

    pub(super) fn merge_into(self, previous: PersistedRunChanges) -> PersistedRunChanges {
        let mut merged = merge_persisted_executions(previous, self.executions);
        merged.version = PERSISTED_CHANGES_VERSION;
        merged.planning.extend(self.planning);
        if self.publication.is_some() {
            merged.publication = self.publication;
        }
        merged
    }
}

type Writes = HashMap<String, Weak<Mutex<()>>>;
static WRITES: OnceLock<Mutex<Writes>> = OnceLock::new();

pub(crate) fn write_lock(root: &Path, run: &str) -> Result<Arc<Mutex<()>>, String> {
    // Runtime roots already exist. Canonicalize before keying the gate so two
    // aliases of one data directory cannot race the same sidecar/temp file.
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    // Key only the existing root through filesystem identity. Resolving the
    // not-yet-created sidecar directory can change case normalization on macOS
    // as it appears, allowing simultaneous writers to acquire different gates.
    // Folding Run IDs is conservative on case-sensitive filesystems and also
    // serializes aliases on case-insensitive ones.
    let key = format!(
        "{}\0{}",
        crate::path_identity::path_key(&root),
        run.to_ascii_lowercase()
    );
    let mut writes = WRITES
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    writes.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = writes.get(&key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    writes.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

pub(super) fn persist(root: &Path, run: &str) -> Result<(), String> {
    persist_with(root, run, || {})
}

pub(super) fn save_pending_freeze(
    root: &Path,
    run: &str,
    store: &crate::store::Store,
) -> Result<(), String> {
    let pending = || -> Result<bool, String> {
        let guard = cache().lock().map_err(|e| e.to_string())?;
        Ok(guard.pending_frozen_saves.contains(run))
    };
    if !pending()? {
        return Ok(());
    }
    let gate = write_lock(root, run)?;
    let _writer = gate.lock().map_err(|e| e.to_string())?;
    // A terminal writer may already have saved the rows. A deletion owns this
    // same gate during cleanup, so a stale reader cannot recreate its sidecar.
    if !pending()? || store.run_was_deleted(run)? {
        return Ok(());
    }
    persist_locked(root, run, || {})
}

fn persist_with(root: &Path, run: &str, after_capture: impl FnOnce()) -> Result<(), String> {
    let lock = write_lock(root, run)?;
    let _writer = lock.lock().map_err(|e| e.to_string())?;
    persist_locked(root, run, after_capture)
}

fn persist_locked(root: &Path, run: &str, after_capture: impl FnOnce()) -> Result<(), String> {
    let Some(path) = persisted_path(root, run) else {
        return Ok(());
    };
    // Missing, incompatible, or corrupt cache files can be rebuilt. An I/O
    // error could hide valid executions that are no longer in memory.
    let previous = read_persisted(&path)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let previous_had_entries = !previous.executions.is_empty()
        || !previous.planning.is_empty()
        || previous.publication.is_some();
    let (captured, captured_seq, captured_generation) = {
        let guard = cache().lock().map_err(|e| e.to_string())?;
        let seq = guard.mutation_seq.get(run).copied().unwrap_or(0);
        (
            CacheSnapshot::capture(&guard, run),
            seq,
            guard.run_generation(run),
        )
    };
    after_capture();
    let persisted = captured.merge_into(previous);
    let has_entries = !persisted.executions.is_empty()
        || !persisted.planning.is_empty()
        || persisted.publication.is_some();
    if has_entries {
        // Keep the existing sidecar schema and save boundary. Large merges,
        // JSON serialization and I/O do not hold the shared cache mutex.
        let bytes = serde_json::to_vec(&persisted).map_err(|e| e.to_string())?;
        let directory = path.parent().ok_or("Invalid file-change path")?;
        fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        let temporary = path.with_file_name("changes.json.tmp");
        if let Err(error) = fs::write(&temporary, bytes) {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        if let Err(error) = fs::rename(&temporary, &path) {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
    }
    if let Ok(mut guard) = cache().lock() {
        // A Run with nothing to write can also be evicted, but it did not
        // create a sidecar and must not be marked hydrated.
        guard.mark_persisted_if_unchanged(
            run,
            captured_seq,
            captured_generation,
            has_entries && !previous_had_entries,
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "persistence_tests.rs"]
mod tests;

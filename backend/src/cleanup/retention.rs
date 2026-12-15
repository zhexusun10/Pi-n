//! Disposable, lease-local index of the Git objects and views protected by
//! each Run. Only business events affect retention, not log or usage commits.
use super::{RunRetention, Store};
use crate::store::heads::HeadStamp;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex},
};

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;

// Estimated strings and tree nodes, not process RSS. Overflow only disables
// reuse: it must never truncate the result used to delete objects.
const INDEX_BYTES: usize = 16 * 1024 * 1024;
type Evidence = (BTreeSet<String>, BTreeSet<String>);

struct Entry {
    sequence: i64,
    weight: usize,
    evidence: RunRetention,
}

impl Entry {
    fn replay(store: &Store, id: &str, sequence: i64) -> Result<Self, String> {
        let (state, covered_heads) = store.load_for_retention(id)?;
        let evidence = RunRetention::from_snapshot(&state, covered_heads);
        let weight = 256
            + id.len()
            + evidence.repository.as_os_str().len()
            + evidence
                .protected
                .iter()
                .chain(&evidence.retained_views)
                .map(|head| 64 + head.len())
                .sum::<usize>();
        Ok(Self {
            sequence,
            weight,
            evidence,
        })
    }
}

struct Catalog {
    stamp: HeadStamp,
    complete: bool,
    runs: HashMap<Arc<str>, Arc<Entry>>,
}

#[derive(Default)]
pub(crate) struct RetentionIndex(Mutex<Option<Arc<Catalog>>>);

impl RetentionIndex {
    pub(super) fn collect(
        &self,
        store: &Store,
        excluded: &str,
        repository: Option<&Path>,
    ) -> Result<Evidence, String> {
        let shadow = repository.and_then(|repo| crate::workspace::shadow_repo_dir(repo).ok());
        let mut bindings = HashMap::new();
        let (mut protected, mut views) = Evidence::default();
        self.visit(store, excluded, INDEX_BYTES, |row| {
            if let Some(target) = repository {
                // Filesystem aliases may change independently of SQLite. Resolve
                // each spelling once per call, even on a complete cache hit.
                let path = &row.repository;
                let matched = bindings.get(path).copied().unwrap_or_else(|| {
                    let matched = !path.as_os_str().is_empty()
                        && (crate::path_identity::same_path(path, target)
                            || shadow.as_ref().is_some_and(|expected| {
                                crate::workspace::shadow_repo_dir(path)
                                    .is_ok_and(|p| p == *expected)
                            }));
                    bindings.insert(path.clone(), matched);
                    matched
                });
                if !matched {
                    return;
                }
            }
            protected.extend(row.protected.iter().cloned());
            views.extend(row.retained_views.iter().cloned());
        })?;
        Ok((protected, views))
    }

    // The visitor builds a private union. Only use its result on success.
    fn visit(
        &self,
        store: &Store,
        excluded: &str,
        mut budget: usize,
        mut include: impl FnMut(&RunRetention),
    ) -> Result<(), String> {
        let stamp = store.head_stamp()?;
        // Neither SQLite nor filesystem access takes place under the index lock.
        let previous = self.0.lock().map_err(|e| e.to_string())?.clone();
        let reusable = previous
            .as_ref()
            .filter(|old| old.stamp.repairs == stamp.repairs);
        let base = reusable.filter(|old| {
            old.complete && old.stamp.epoch == stamp.epoch && old.stamp.sequence <= stamp.sequence
        });
        let mut replacement = None;
        if let Some(hit) = base.filter(|old| old.stamp == stamp) {
            for (id, entry) in &hit.runs {
                if id.as_ref() != excluded {
                    include(&entry.evidence);
                }
            }
        } else {
            // Appends need just the changed suffix. Deletions must reconcile
            // membership but can reuse surviving rows. Repairs invalidate all.
            let heads = store.retention_heads(base.map(|old| old.stamp.sequence))?;
            let mut next = Catalog {
                stamp,
                complete: true,
                runs: base.map(|old| old.runs.clone()).unwrap_or_default(),
            };
            for (id, _) in &heads {
                next.runs.remove(id.as_str());
            }
            for (id, entry) in &next.runs {
                budget = budget.saturating_sub(entry.weight);
                if id.as_ref() != excluded {
                    include(&entry.evidence);
                }
            }
            for (id, sequence) in heads {
                let hit = reusable
                    .and_then(|old| old.runs.get(id.as_str()))
                    .filter(|e| e.sequence == sequence);
                let entry = if let Some(hit) = hit {
                    Arc::clone(hit)
                } else if id == excluded {
                    next.complete = false;
                    continue;
                } else {
                    Arc::new(Entry::replay(store, &id, sequence)?)
                };
                if id != excluded {
                    include(&entry.evidence);
                }
                if entry.weight <= budget {
                    budget -= entry.weight;
                    next.runs.insert(id.into(), entry);
                } else {
                    next.complete = false;
                }
            }
            replacement = Some(Arc::new(next));
        }
        // Replays own separate WAL snapshots. Never publish or prune from a
        // mixed generation, or replace a concurrent refresh with older data.
        if store.head_stamp()? != stamp {
            return Err("Run history changed during retention scan; defer shadow cleanup".into());
        }
        if replacement.is_some() {
            let mut slot = self.0.lock().map_err(|e| e.to_string())?;
            if slot.as_ref().map(Arc::as_ptr) == previous.as_ref().map(Arc::as_ptr) {
                *slot = replacement;
            }
        }
        Ok(())
    }
}

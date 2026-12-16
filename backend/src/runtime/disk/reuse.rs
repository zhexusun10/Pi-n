//! Slot-specific estimates. These are hints, not ownership grants: admission
//! rechecks the allocator, and the final Git checkout checks the actual delta.
use super::*;
use crate::path_safety::real_child_path;

/// Node -> eligible slots and their incremental costs. An empty inner map
/// deliberately prefers a fresh copy to a more expensive recycled directory.
pub(super) type Quotes = BTreeMap<String, BTreeMap<PathBuf, u64>>;

pub(super) fn candidates(rt: &Runtime) -> Vec<PathBuf> {
    let mut slots: Vec<_> = rt
        .existing_workspace_paths()
        .into_iter()
        .filter(|path| !rt.allocation_workspace_reserved(path, None))
        .collect();
    slots.sort();
    slots
}

fn usable(root: &Path, path: &Path) -> bool {
    path.parent()
        .is_some_and(|p| Runtime::same_workspace_path(p, root))
        && fs::symlink_metadata(path)
            .is_ok_and(|m| m.is_dir() && !crate::workspace_symlinks::is_link(&m))
}

impl Budget {
    pub fn idle_for(&self, rt: &Runtime, node: &str) -> Option<PathBuf> {
        let Some(quotes) = self.reuse.get(node) else {
            return rt.idle_workspace_path();
        };
        let root = rt.run_workspace_root();
        quotes
            .iter()
            .filter(|(path, cost)| {
                **cost <= self.costs[node]
                    && usable(&root, path)
                    && !rt.allocation_workspace_reserved(path, None)
            })
            .min_by_key(|(_, cost)| **cost)
            .map(|(path, _)| path.clone())
    }
}

pub(super) struct ReuseProbe<'a> {
    pub repository: &'a Path,
    pub worktrees: &'a Path,
    pub head: &'a str,
    pub base: u64,
    pub live: &'a [(PathBuf, u64)],
}

impl ReuseProbe<'_> {
    pub fn measure(&self, slots: &[PathBuf], heads: &BTreeMap<String, BTreeSet<String>>) -> Quotes {
        let mut quotes = Quotes::new();
        // Compute each live file hash at most once across the whole pool.
        let mut hashes = BTreeMap::new();
        for slot in slots {
            if !usable(self.worktrees, slot)
                || crate::workspace_view::validate_ready(slot, self.repository).is_err()
            {
                continue;
            }
            let base_delta = if self.head.is_empty() {
                self.live_delta(slot, &mut hashes)
            } else {
                workspace::rewrite_bytes(slot, self.head).ok()
            };
            let Some(base_delta) = base_delta else {
                continue;
            };
            let mut measured = BTreeMap::new();
            for (node, inputs) in heads {
                let delta = match inputs.len() {
                    0 => base_delta,
                    1 => {
                        let parent = inputs.first().unwrap();
                        if !matches!(parent.len(), 40 | 64)
                            || !parent.bytes().all(|c| c.is_ascii_hexdigit())
                        {
                            continue;
                        }
                        let Some(parent_delta) = *measured
                            .entry(parent)
                            .or_insert_with(|| workspace::rewrite_bytes(slot, parent).ok())
                        else {
                            continue;
                        };
                        base_delta.max(parent_delta)
                    }
                    _ => continue, // a multi-head merge can require extra copies
                };
                quotes
                    .entry(node.clone())
                    .or_default()
                    .insert(slot.clone(), delta.saturating_add(delta / 10));
            }
        }
        quotes
    }

    // Before capture there is no target tree. Credit only source bytes whose
    // recorded slot blob matches. Charge missing/modified slot files back to
    // the estimate; a filename or an equal length alone is never sufficient.
    fn live_delta(
        &self,
        slot: &Path,
        hashes: &mut BTreeMap<PathBuf, Option<String>>,
    ) -> Option<u64> {
        let tree = workspace::git(slot, &["ls-tree", "-r", "-z", "HEAD"]).ok()?;
        let blobs: BTreeMap<_, _> = tree
            .split('\0')
            .filter_map(|item| {
                let (header, name) = item.split_once('\t')?;
                let (mode, id) = header.split_once(" blob ")?;
                matches!(mode, "100644" | "100755").then_some((Path::new(name), id))
            })
            .collect();
        let mut saved = 0u64;
        for (file, len) in self.live {
            let relative = file.strip_prefix(self.repository).ok()?;
            let Some(&id) = blobs.get(relative) else {
                continue;
            };
            let hash = hashes.entry(file.clone()).or_insert_with(|| {
                let path = real_child_path(self.repository, file, true).ok()??;
                if fs::metadata(&path).ok()?.len() != *len {
                    return None;
                }
                git2::Oid::hash_file(git2::ObjectType::Blob, &crate::native::host_path(&path))
                    .ok()
                    .map(|id| id.to_string())
            });
            let Some(hash) = hash else { continue };
            let matches = if id.len() == 40 {
                hash == id
            } else {
                // SHA-256 repositories use a different object ID format.
                let Ok(Some(path)) = real_child_path(slot, &slot.join(relative), true) else {
                    continue;
                };
                git2::Oid::hash_file(git2::ObjectType::Blob, &crate::native::host_path(&path))
                    .is_ok_and(|id| id.to_string() == *hash)
            };
            if matches {
                saved = saved.saturating_add(*len);
            }
        }
        let dirty = workspace::rewrite_bytes(slot, "HEAD").ok()?;
        Some(self.base.saturating_sub(saved.saturating_sub(dirty)))
    }
}

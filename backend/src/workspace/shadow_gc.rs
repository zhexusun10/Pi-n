//! Retention and reclamation of shadow Git refs, objects, and project views.

use super::{git, git_bytes, host_ref_lock, shadow_use_lock};
use std::{fs, path::Path};

/// Check that every protected commit that actually exists in `shadow` is
/// reachable from `shadow`'s current refs (either directly a ref tip in
/// `remaining`, or an ancestor of a remaining ref). Objects belonging to other
/// repositories or not present in `shadow` do not block GC of `shadow`.
fn all_present_protected_objects_reachable(
    shadow: &Path,
    shadow_text: &str,
    protected: &std::collections::BTreeSet<String>,
    remaining: &std::collections::BTreeSet<&str>,
) -> bool {
    let not_tips: Vec<&str> = protected
        .iter()
        .map(String::as_str)
        .filter(|oid| !oid.is_empty() && !remaining.contains(oid))
        .collect();
    if not_tips.is_empty() {
        return true;
    }
    let mut batch_input = String::new();
    for oid in &not_tips {
        batch_input.push_str(oid);
        batch_input.push('\n');
    }
    let Ok(check_bytes) = git_bytes(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "cat-file",
            "--batch-check=%(objectname) %(objecttype)",
        ],
        None,
        Some(batch_input.as_bytes()),
    ) else {
        return false;
    };
    let Ok(check_output) = String::from_utf8(check_bytes) else {
        return false;
    };
    let mut present_commits: Vec<&str> = Vec::new();
    for line in check_output.lines() {
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else {
            continue;
        };
        if parts.next() == Some("commit") {
            present_commits.push(oid);
        }
    }
    if present_commits.is_empty() {
        return true;
    }
    let mut args = vec!["--git-dir", shadow_text, "rev-list", "--max-count=1"];
    args.extend(present_commits.iter().copied());
    args.extend(["--not", "--all"]);
    match git(shadow, &args) {
        Ok(unreachable) => unreachable.trim().is_empty(),
        Err(_) => false,
    }
}

/// Remove refs owned by a deleted Run and reclaim objects that are no longer
/// reachable from any remaining Pi^n ref. Shared source databases keep
/// their other Run refs, source snapshots and published results intact.
#[cfg(test)]
pub(crate) fn prune_shadow_run_refs(
    shadow: &Path,
    run_id: &str,
    protected: &std::collections::BTreeSet<String>,
    reclaim_objects: bool,
) -> Result<(), String> {
    prune_shadow_run_refs_for_source(shadow, None, run_id, protected, reclaim_objects)
}

/// Strict lock hierarchy: `shadow_use_lock` (write when GC/view pruning runs) -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_run_refs_for_source(
    shadow: &Path,
    source: Option<&Path>,
    run_id: &str,
    protected: &std::collections::BTreeSet<String>,
    reclaim_objects: bool,
) -> Result<(), String> {
    prune_shadow_run_refs_for_source_with_views(
        shadow,
        source,
        run_id,
        protected,
        None,
        reclaim_objects,
    )
}

/// Strict lock hierarchy: `shadow_use_lock` (write when GC/view pruning runs) -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_run_refs_for_source_with_views(
    shadow: &Path,
    source: Option<&Path>,
    run_id: &str,
    protected: &std::collections::BTreeSet<String>,
    retained_views: Option<&std::collections::BTreeSet<String>>,
    reclaim_objects: bool,
) -> Result<(), String> {
    prune_shadow_run_refs_for_source_with_retention(
        shadow,
        source,
        run_id,
        reclaim_objects,
        retained_views.is_some(),
        || Ok((protected.clone(), retained_views.cloned())),
    )
}

/// Strict lock hierarchy: `shadow_use_lock` (write when GC/view pruning runs) -> `host_ref_lock`.
/// Resolves `protected` and optional `retained_views` *after* acquiring
/// `shadow_use_lock` so concurrent Runs cannot have freshly created commits or
/// views pruned against a stale SQLite snapshot.
pub(crate) fn prune_shadow_run_refs_for_source_with_retention<F>(
    shadow: &Path,
    source: Option<&Path>,
    run_id: &str,
    reclaim_objects: bool,
    prune_views: bool,
    resolve_retention: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<
        (
            std::collections::BTreeSet<String>,
            Option<std::collections::BTreeSet<String>>,
        ),
        String,
    >,
{
    uuid::Uuid::parse_str(run_id).map_err(|_| "Invalid Run ID for shadow cleanup")?;
    let shadow_lock = shadow_use_lock(shadow)?;
    let exclusive = reclaim_objects || prune_views;
    let _write_guard = if exclusive {
        Some(shadow_lock.write().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let _read_guard = if !exclusive {
        Some(shadow_lock.read().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let ref_lock = source.map(host_ref_lock).transpose()?;
    let _ref_guard = ref_lock
        .as_ref()
        .map(|lock| lock.lock().map_err(|e| e.to_string()))
        .transpose()?;
    let (protected, retained_views) = resolve_retention()?;
    let protected = &protected;
    let retained_views = retained_views.as_ref();
    let metadata = match fs::symlink_metadata(shadow) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!(
            "Refusing linked or non-directory shadow repository: {}",
            shadow.display()
        ));
    }
    let shadow_text = shadow.to_str().ok_or("Invalid shadow path")?;
    let prefix = format!("refs/pi-n/runs/{run_id}/");
    let run_refs = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(refname)",
            &prefix,
        ],
    )?;
    let mut transaction = String::new();
    for reference in run_refs.lines().filter(|line| !line.is_empty()) {
        transaction.push_str(&format!("delete {reference}\n"));
    }
    let mut changed = !transaction.is_empty();
    if changed {
        git_bytes(
            shadow,
            &["--git-dir", shadow_text, "update-ref", "--stdin"],
            None,
            Some(transaction.as_bytes()),
        )?;
    }

    // Node result commits are also pinned under refs/pi-n/heads/<commit>,
    // and source deduplication caches live under refs/pi-n/inputs/<key>.
    // Keep cache refs only while a root ref (HEAD, another Run, a published
    // result or protected live-Run evidence) still points at the same object.
    let refs = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(refname) %(objectname)",
        ],
    )?;
    let mut referenced = std::collections::BTreeSet::new();
    if let Ok(head) = git(shadow, &["--git-dir", shadow_text, "rev-parse", "--verify", "HEAD"]) {
        if !head.is_empty() {
            referenced.insert(head);
        }
    }
    let mut cache_refs = Vec::new();
    for line in refs.lines() {
        let Some((reference, object)) = line.split_once(' ') else {
            continue;
        };
        if reference.starts_with("refs/pi-n/heads/")
            || reference.starts_with("refs/pi-n/inputs/")
        {
            cache_refs.push((reference.to_string(), object.to_string()));
        } else {
            referenced.insert(object.to_string());
        }
    }
    let mut head_transaction = String::new();
    for (reference, object) in cache_refs {
        if !referenced.contains(&object) && !protected.contains(&object) {
            head_transaction.push_str(&format!("delete {reference}\n"));
        }
    }
    if !head_transaction.is_empty() {
        changed = true;
        git_bytes(
            shadow,
            &["--git-dir", shadow_text, "update-ref", "--stdin"],
            None,
            Some(head_transaction.as_bytes()),
        )?;
    }
    if changed && reclaim_objects {
        // Refuse to prune when another live Run references a commit that is no
        // longer pinned by any ref; a missing pin is recovery evidence, not a
        // reason to delete it.
        let remaining = git(
            shadow,
            &[
                "--git-dir",
                shadow_text,
                "for-each-ref",
                "--format=%(objectname)",
            ],
        )?;
        let remaining: std::collections::BTreeSet<&str> = remaining.lines().collect();
        if all_present_protected_objects_reachable(shadow, shadow_text, protected, &remaining) {
            // Reflogs can keep otherwise unreachable objects alive; expire them
            // before pruning. The exclusive shadow lock + host ref lock
            // serialize this against concurrent snapshot writes.
            git(
                shadow,
                &[
                    "--git-dir",
                    shadow_text,
                    "reflog",
                    "expire",
                    "--expire=now",
                    "--all",
                ],
            )?;
            git(
                shadow,
                &["--git-dir", shadow_text, "gc", "--prune=now", "--quiet"],
            )?;
            let view_policy = match retained_views {
                Some(retained) => AgentViewPrunePolicy::RecordedCompleted {
                    protected,
                    retained_views: retained,
                },
                None => AgentViewPrunePolicy::DeadCommitsOnly,
            };
            prune_dead_agent_views(shadow, shadow_text, view_policy);
        } else if let Some(retained) = retained_views {
            prune_dead_agent_views(
                shadow,
                shadow_text,
                AgentViewPrunePolicy::RecordedCompleted {
                    protected,
                    retained_views: retained,
                },
            );
        }
    } else if let Some(retained) = retained_views {
        prune_dead_agent_views(
            shadow,
            shadow_text,
            AgentViewPrunePolicy::RecordedCompleted {
                protected,
                retained_views: retained,
            },
        );
    }
    Ok(())
}

/// Reclaim unreferenced cache refs (`refs/pi-n/heads/*`, `refs/pi-n/inputs/*`),
/// dead `agent-views/` and unreachable Git objects from a retained shadow
/// repository (e.g. a standard Git project after a Run settles) without
/// removing any live Run's `refs/pi-n/runs/*` or protected commits.
#[cfg(test)]
pub(crate) fn prune_shadow_unreachable(
    shadow: &Path,
    protected: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    prune_shadow_unreachable_for_source(shadow, None, protected)
}

/// Strict lock hierarchy: `shadow_use_lock.write()` -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_unreachable_for_source(
    shadow: &Path,
    source: Option<&Path>,
    protected: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    prune_shadow_unreachable_for_source_with_views(shadow, source, protected, None)
}

/// Strict lock hierarchy: `shadow_use_lock.write()` -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_unreachable_for_source_with_views(
    shadow: &Path,
    source: Option<&Path>,
    protected: &std::collections::BTreeSet<String>,
    retained_views: Option<&std::collections::BTreeSet<String>>,
) -> Result<(), String> {
    prune_shadow_unreachable_for_source_with_retention(shadow, source, || {
        Ok(Some((protected.clone(), retained_views.cloned())))
    })
}

/// Strict lock hierarchy: `shadow_use_lock.write()` -> `host_ref_lock`.
/// Resolves `protected` and optional `retained_views` *after* acquiring
/// `shadow_use_lock.write()` (returning `Ok(None)` to skip when another Run now
/// requires the shadow repository).
pub(crate) fn prune_shadow_unreachable_for_source_with_retention<F>(
    shadow: &Path,
    source: Option<&Path>,
    resolve_retention: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<
        Option<(
            std::collections::BTreeSet<String>,
            Option<std::collections::BTreeSet<String>>,
        )>,
        String,
    >,
{
    let shadow_lock = shadow_use_lock(shadow)?;
    let _shadow_guard = shadow_lock.write().map_err(|e| e.to_string())?;
    let ref_lock = source.map(host_ref_lock).transpose()?;
    let _ref_guard = ref_lock
        .as_ref()
        .map(|lock| lock.lock().map_err(|e| e.to_string()))
        .transpose()?;
    let Some((protected, retained_views)) = resolve_retention()? else {
        return Ok(());
    };
    let protected = &protected;
    let retained_views = retained_views.as_ref();
    let metadata = match fs::symlink_metadata(shadow) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!(
            "Refusing linked or non-directory shadow repository: {}",
            shadow.display()
        ));
    }
    let shadow_text = shadow.to_str().ok_or("Invalid shadow path")?;
    let refs = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(refname) %(objectname)",
        ],
    )?;
    let mut referenced = std::collections::BTreeSet::new();
    if let Ok(head) = git(shadow, &["--git-dir", shadow_text, "rev-parse", "--verify", "HEAD"]) {
        if !head.is_empty() {
            referenced.insert(head);
        }
    }
    let mut cache_refs = Vec::new();
    for line in refs.lines() {
        let Some((reference, object)) = line.split_once(' ') else {
            continue;
        };
        if reference.starts_with("refs/pi-n/heads/")
            || reference.starts_with("refs/pi-n/inputs/")
        {
            cache_refs.push((reference.to_string(), object.to_string()));
        } else {
            referenced.insert(object.to_string());
        }
    }
    let mut head_transaction = String::new();
    for (reference, object) in cache_refs {
        if !referenced.contains(&object) && !protected.contains(&object) {
            head_transaction.push_str(&format!("delete {reference}\n"));
        }
    }
    let removed_cache_refs = !head_transaction.is_empty();
    if removed_cache_refs {
        git_bytes(
            shadow,
            &["--git-dir", shadow_text, "update-ref", "--stdin"],
            None,
            Some(head_transaction.as_bytes()),
        )?;
    }
    let remaining = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(objectname)",
        ],
    )?;
    let remaining: std::collections::BTreeSet<&str> = remaining.lines().collect();
    if all_present_protected_objects_reachable(shadow, shadow_text, protected, &remaining) {
        if removed_cache_refs {
            git(
                shadow,
                &[
                    "--git-dir",
                    shadow_text,
                    "reflog",
                    "expire",
                    "--expire=now",
                    "--all",
                ],
            )?;
            git(
                shadow,
                &["--git-dir", shadow_text, "gc", "--prune=now", "--quiet"],
            )?;
        } else {
            let _ = git(
                shadow,
                &["--git-dir", shadow_text, "gc", "--auto", "--quiet"],
            );
        }
        let view_policy = match retained_views {
            Some(retained) => AgentViewPrunePolicy::RecordedCompleted {
                protected,
                retained_views: retained,
            },
            None => AgentViewPrunePolicy::DeadCommitsOnly,
        };
        prune_dead_agent_views(shadow, shadow_text, view_policy);
    }
    Ok(())
}

#[derive(Copy, Clone)]
enum AgentViewPrunePolicy<'a> {
    /// Only remove `agent-views/<sha>` whose Git commit no longer exists.
    DeadCommitsOnly,
    /// Remove dead commits plus views known to belong to recorded completed
    /// Runs (`protected` minus `retained_views`), never touching uncommitted
    /// in-flight views from a concurrent active Run.
    RecordedCompleted {
        protected: &'a std::collections::BTreeSet<String>,
        retained_views: &'a std::collections::BTreeSet<String>,
    },
    /// Caller holds `shadow_use_lock.write()` with no active Graph/Planner
    /// workers and resolved `retained_views` under the lock: reclaim every
    /// view not in `retained_views` or shadow `HEAD`/published refs.
    IdleRetained {
        retained_views: &'a std::collections::BTreeSet<String>,
    },
}

/// Prune obsolete `agent-views/` directories inside `shadow` while the caller
/// already holds `shadow_use_lock(shadow)?.write()` (and no active Graph or
/// Planner work can reference unretained views). Keeps `HEAD`, published refs,
/// and every commit in `retained_views`.
pub(crate) fn prune_shadow_agent_views_locked(
    shadow: &Path,
    retained_views: &std::collections::BTreeSet<String>,
) -> usize {
    let Some(shadow_text) = shadow.to_str() else {
        return 0;
    };
    prune_dead_agent_views(
        shadow,
        shadow_text,
        AgentViewPrunePolicy::IdleRetained { retained_views },
    )
}

fn prune_dead_agent_views(
    shadow: &Path,
    shadow_text: &str,
    policy: AgentViewPrunePolicy<'_>,
) -> usize {
    let views = shadow.join("agent-views");
    let Ok(entries) = fs::read_dir(&views) else {
        return 0;
    };
    let mut keep_heads = std::collections::BTreeSet::new();
    if !matches!(policy, AgentViewPrunePolicy::DeadCommitsOnly) {
        for reference in [
            "HEAD",
            "refs/pi-n/published/source",
            "refs/pi-n/published/composed",
        ] {
            if let Ok(head) = git(
                shadow,
                &["--git-dir", shadow_text, "rev-parse", "--verify", reference],
            ) {
                if !head.is_empty() {
                    keep_heads.insert(head);
                }
            }
        }
    }
    let stale_cutoff = std::time::Duration::from_secs(3600);
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.contains(".pending-") {
            // Leave recent pending captures alone: node view capture runs
            // outside the host ref lock. Only reclaim old crash leftovers.
            if meta
                .modified()
                .ok()
                .and_then(|mtime| mtime.elapsed().ok())
                .is_some_and(|age| age > stale_cutoff)
            {
                if crate::workspace_cleanup::remove_tree(&path).is_ok() {
                    removed += 1;
                }
            }
            continue;
        }
        if matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit()) {
            let unneeded = match policy {
                AgentViewPrunePolicy::DeadCommitsOnly => false,
                AgentViewPrunePolicy::RecordedCompleted {
                    protected,
                    retained_views,
                } => {
                    protected.contains(name)
                        && !retained_views.contains(name)
                        && !keep_heads.contains(name)
                }
                AgentViewPrunePolicy::IdleRetained { retained_views } => {
                    !retained_views.contains(name) && !keep_heads.contains(name)
                }
            };
            let remove = unneeded
                || git(
                    shadow,
                    &[
                        "--git-dir",
                        shadow_text,
                        "cat-file",
                        "-e",
                        &format!("{name}^{{commit}}"),
                    ],
                )
                .is_err();
            if remove && crate::workspace_cleanup::remove_tree(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

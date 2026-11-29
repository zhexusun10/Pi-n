//! Immutable previews for Direct executions without Git before/after snapshots.
use super::{bash_verify, cache, direct_baseline, file_diff, FileChangeItem};
use crate::model::Execution;
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub(super) type Previews = BTreeMap<String, file_diff::ParsedFileDiff>;
const MAX_PATHS: usize = 32;
const MAX_BYTES: usize = 512 * 1024;

fn bash_row(item: &FileChangeItem) -> bool {
    matches!(
        item.source.as_deref(),
        Some("bash" | "bash-delta" | bash_verify::VERIFIED_SOURCE)
    ) && !bash_verify::is_unverified(item)
}

pub(super) fn record(run: &str, exec: &Execution) {
    let Some(base) = direct_baseline(run, &exec.id) else {
        return;
    };
    let key = (run.to_owned(), exec.id.clone());
    let (summary, token) = {
        let Ok(guard) = cache().lock() else {
            return;
        };
        if guard.direct_previews.contains_key(&key) {
            return;
        }
        (guard.execution_log_view(&key), guard.log_token(&key))
    };
    let Some(summary) = summary else {
        return;
    };
    let rows: Vec<_> = summary.files.into_iter().filter(|item| {
        bash_row(item) && base.can_verify(&item.path)
            && item.old_path.as_deref().is_none_or(|old| base.can_verify(old))
    }).take(MAX_PATHS).collect();
    if rows.is_empty() {
        return;
    }
    let root = std::path::PathBuf::from(&exec.worktree);
    let Some(previews) = bash_verify::within_deadline(bash_verify::BASELINE_DEADLINE, move || {
        let mut previews = BTreeMap::new();
        let mut remaining = MAX_BYTES;
        for row in rows {
            let diff = file_diff::direct_tree_diff(&root, base.head(), &row.path, row.old_path.as_deref());
            let diff = match diff {
                None if row.status == "added" => file_diff::direct_added_preview(&root, &row.path),
                other => other,
            };
            let Some(diff) = diff else {
                continue;
            };
            let Ok(bytes) = serde_json::to_vec(&(&row.path, &diff)) else {
                continue;
            };
            if bytes.len() <= remaining {
                remaining -= bytes.len();
                previews.insert(row.path, diff);
            }
        }
        previews
    }) else {
        return;
    };
    if previews.is_empty() {
        return;
    }
    let Ok(mut guard) = cache().lock() else {
        return;
    };
    if guard.log_token(&key) == token && !guard.direct_previews.contains_key(&key) {
        guard.direct_previews.insert(key, Arc::new(previews));
        guard.note_mutation(run);
    }
}

/// A saved patch covers an entire execution. A known Bash row without a
/// saved patch marks a gap that tool-level patches can only partly fill.
pub(crate) fn lookup<'a>(
    root: &Path,
    run: &str,
    executions: impl Iterator<Item = &'a str>,
    path: &str,
) -> BTreeMap<String, Option<file_diff::ParsedFileDiff>> {
    super::hydrate_run(root, run);
    let Ok(guard) = cache().lock() else {
        return BTreeMap::new();
    };
    let previews = guard.direct_previews.for_run(run);
    let frozen = guard.frozen.for_run(run);
    let logs = guard.log_changes.for_run(run);
    let matches = |item: &FileChangeItem| item.path == path && bash_row(item);
    executions
        .filter_map(|id| {
            if let Some(patch) = previews.and_then(|saved| saved.get(id)?.get(path)) {
                return Some((
                    id.to_owned(),
                    (!patch.snapshot_unavailable).then(|| patch.clone()),
                ));
            }
            let known = frozen
                .and_then(|rows| rows.get(id))
                .is_some_and(|rows| rows.iter().any(matches))
                || logs
                    .and_then(|logs| logs.get(id))
                    .is_some_and(|log| log.files.iter().any(matches));
            known.then(|| (id.to_owned(), None))
        })
        .collect()
}

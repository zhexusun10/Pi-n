//! Read-side file review: filter, rank, page and fingerprint display rows.
//! None of these transforms change the collected or persisted evidence.

use super::{
    combine_content_versions, direct_snapshot, file_content_fingerprint, FileChangeItem,
    FileChangeSummary,
};
use crate::model::Snapshot;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Component, Path},
};

/// The first page keeps full totals even when a Run has thousands of paths.
pub const MAX_DISPLAYED_FILE_CHANGES: usize = 60;

/// Hide untracked ignored/generated artifacts, never tracked project files.
pub fn filter_display_ignored(summary: FileChangeSummary, state: &Snapshot) -> FileChangeSummary {
    if summary.files.is_empty() {
        return summary;
    }
    let Some(repo_str) = state
        .config
        .as_ref()
        .map(|config| config.repository.as_str())
        .filter(|p| !p.is_empty())
    else {
        return summary;
    };
    let repo = Path::new(repo_str);
    // Snapshot rows were already filtered using the rules at capture time.
    let paths: Vec<&str> = summary
        .files
        .iter()
        .filter(|item| item.source.as_deref() != Some(direct_snapshot::SOURCE))
        .map(|item| item.path.as_str())
        .collect();
    if paths.is_empty() {
        return summary;
    }
    let raw_ignored = crate::workspace::project_ignored_paths_raw(repo, &paths);
    let has_generated = summary
        .files
        .iter()
        .any(|item| crate::workspace::is_generated_artifact(Path::new(&item.path)));
    if raw_ignored.is_empty() && !has_generated {
        return summary;
    }
    let tracked = crate::workspace::project_tracked_paths(repo);
    let tracked_index = crate::workspace::TrackedPathIndex::new(repo, &tracked);
    let is_hidden = |path: &str| {
        (raw_ignored.contains(path) || crate::workspace::is_generated_artifact(Path::new(path)))
            && !tracked_index.matches(path)
    };
    let active = summary.active_file_path.filter(|path| !is_hidden(path));
    let files = summary
        .files
        .into_iter()
        .filter(|item| {
            item.source.as_deref() == Some(direct_snapshot::SOURCE) || !is_hidden(&item.path)
        })
        .collect();
    FileChangeSummary::from_files(files, summary.is_running, active)
        .with_incomplete(summary.incomplete)
}

/// Independent reads with different order versions cannot be joined by offset.
pub(crate) fn rank_summary_files(files: &mut [FileChangeItem]) -> String {
    files.sort_unstable_by(|first, second| {
        let lead = |item: &FileChangeItem| matches!(item.status.as_str(), "added" | "deleted");
        let changed = |item: &FileChangeItem| item.additions + item.deletions;
        lead(second)
            .cmp(&lead(first))
            .then_with(|| changed(second).cmp(&changed(first)))
            .then_with(|| first.path.cmp(&second.path))
    });
    let mut order = DefaultHasher::new();
    for item in files {
        item.path.hash(&mut order);
    }
    format!("{:016x}", order.finish())
}

pub fn cap_summary_files(mut summary: FileChangeSummary, limit: usize) -> FileChangeSummary {
    if summary.files.len() > limit {
        rank_summary_files(&mut summary.files);
        summary.files.truncate(limit);
    }
    summary
}

fn is_safe_relative_path(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty()
        && !p.is_absolute()
        && p.components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// Live rows prefer the newest owning execution's worktree over the repository
/// root. Settled snapshots and frozen commit rows retain their original version.
pub fn refresh_live_content_versions(summary: &mut FileChangeSummary, state: &Snapshot) {
    let repo = state
        .config
        .as_ref()
        .map(|config| Path::new(&config.repository))
        .filter(|path| !path.as_os_str().is_empty() && path.exists());
    let executions: HashMap<_, _> = state
        .executions
        .iter()
        .chain(state.mergers.iter())
        .map(|exec| (exec.id.as_str(), exec))
        .collect();
    let all_settled_with_commits = state.publication.is_some()
        || (!state.executions.is_empty()
            && state
                .executions
                .iter()
                .chain(state.mergers.iter())
                .filter(|exec| !state.superseded_execution_ids.contains(&exec.id))
                .all(|exec| {
                    exec.status != "running"
                        && exec.after.as_deref().is_some_and(|sha| !sha.is_empty())
                }));
    for item in &mut summary.files {
        if !item.is_running && item.source.as_deref() == Some(direct_snapshot::SOURCE) {
            continue;
        }
        let frozen_commit = all_settled_with_commits
            && item
                .content_version
                .as_deref()
                .is_some_and(|version| version.starts_with("git:"));
        let owners = || {
            item.execution_ids
                .iter()
                .filter_map(|id| executions.get(id.as_str()).copied())
        };
        let settled_direct = owners().any(|exec| exec.before.is_empty())
            && owners().all(|exec| exec.status != "running");
        if frozen_commit
            || settled_direct
            || item.status == "deleted"
            || !is_safe_relative_path(&item.path)
        {
            continue;
        }
        let item_root = owners()
            .filter(|exec| !exec.worktree.is_empty() && Path::new(&exec.worktree).exists())
            .max_by_key(|exec| exec.started_at)
            .map(|exec| Path::new(&exec.worktree))
            .or(repo);
        let Some(root) = item_root else {
            continue;
        };
        if let Some(fp) = file_content_fingerprint(&root.join(&item.path)) {
            item.content_version = combine_content_versions(
                item.content_version.as_deref(),
                Some(&format!("live:{fp}")),
            );
        }
    }
}

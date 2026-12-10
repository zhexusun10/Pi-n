use crate::workspace::project_git;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BranchStatus {
    branch: Option<String>,
    commit: Option<String>,
    upstream: Option<String>,
    ahead: Option<u64>,
    behind: Option<u64>,
    default_branch: Option<String>,
}

fn default_branch(path: &Path, branch: &str) -> Option<String> {
    let remote = project_git(path, &["config", "--get", &format!("branch.{branch}.remote")])
        .unwrap_or_else(|_| "origin".into());
    let prefix = format!("refs/remotes/{remote}/");
    if let Ok(target) = project_git(path, &["symbolic-ref", "-q", &format!("{prefix}HEAD")]) {
        if let Some(name) = target.strip_prefix(&prefix) {
            return Some(name.to_owned());
        }
    }
    // Local-only repositories commonly have no remote HEAD. Use a conventional
    // primary branch only when that local ref actually exists.
    let refs = project_git(path, &["for-each-ref", "--format=%(refname)", "refs/heads/main", "refs/heads/master"]).ok()?;
    ["main", "master"].into_iter().find(|name| {
        refs.lines().any(|line| line.strip_prefix("refs/heads/") == Some(*name))
    }).map(str::to_owned)
}

pub(super) fn read(path: &Path) -> Option<BranchStatus> {
    // Only the selected checkout qualifies. Plain folders may have an internal
    // shadow repository or be nested inside an unrelated checkout.
    if !path.join(".git").exists() {
        return None;
    }
    // Porcelain v2 returns the branch, commit and tracking counts together.
    // Exclude all paths: this footer only needs refs, even in a dirty worktree.
    let status = project_git(path, &[
        "-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch", "--ahead-behind",
        "--untracked-files=no", "--ignore-submodules=all", "--", ":(top,exclude)**",
    ]).ok()?;
    let field = |key: &str| status.lines().find_map(|line| line.strip_prefix(key));
    let head = field("# branch.head ")?;
    let branch = (head != "(detached)").then(|| head.to_owned());
    let commit = field("# branch.oid ").filter(|oid| *oid != "(initial)")
        .map(|oid| oid.chars().take(8).collect());
    let counts = field("# branch.ab ").and_then(|line| {
        let (ahead, behind) = line.split_once(' ')?;
        Some((ahead.strip_prefix('+')?.parse().ok()?, behind.strip_prefix('-')?.parse().ok()?))
    });
    let default_branch = branch.as_deref().and_then(|branch| default_branch(path, branch));
    Some(BranchStatus {
        branch, commit, default_branch,
        upstream: field("# branch.upstream ").map(str::to_owned),
        ahead: counts.map(|(ahead, _)| ahead),
        behind: counts.map(|(_, behind)| behind),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum BranchOperation {
    Fetch,
    Pull,
}

pub(super) fn sync(
    repository: PathBuf,
    branch: String,
    upstream: String,
    operation: BranchOperation,
) -> Result<Option<BranchStatus>, String> {
    crate::workspace::validate_binding(&repository)?;
    let lock = super::source_lock(&repository)?;
    let _guard = lock.lock().map_err(|e| e.to_string())?;
    let status = read(&repository).ok_or("无法读取工作区分支状态。")?;
    if status.branch.as_ref() != Some(&branch) || status.upstream.as_ref() != Some(&upstream) {
        return Err("分支或上游已更改，请重新点击分支查看状态。".into());
    }
    match operation {
        BranchOperation::Fetch => {
            // Resolve the remote and source ref from Git's tracking configuration.
            let remote = project_git(&repository, &["config", "--get", &format!("branch.{branch}.remote")])?;
            let merge_ref = project_git(&repository, &["config", "--get", &format!("branch.{branch}.merge")])?;
            if remote != "." {
                project_git(&repository, &["fetch", "--no-tags", "--no-recurse-submodules", "--", &remote, &merge_ref])?;
            }
        }
        BranchOperation::Pull => {
            if status.behind.unwrap_or(0) == 0 {
                return Ok(Some(status));
            }
            project_git(&repository, &["pull", "--no-edit"])?;
        }
    }
    Ok(read(&repository))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::git;

    #[test]
    fn branch_footer_fetch_then_pull_updates_only_the_confirmed_branch() {
        let temp = tempfile::tempdir().unwrap();
        let remote = temp.path().join("remote");
        let checkout = temp.path().join("checkout");
        std::fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "-b", "topic"]).unwrap();
        git(&remote, &["commit", "--allow-empty", "-m", "base"]).unwrap();
        git(temp.path(), &["clone", remote.to_str().unwrap(), "checkout"]).unwrap();
        let base = git(&checkout, &["rev-parse", "HEAD"]).unwrap();
        git(&remote, &["commit", "--allow-empty", "-m", "upstream change"]).unwrap();

        let run = |operation| sync(checkout.clone(), "topic".into(), "origin/topic".into(), operation);
        assert_eq!(run(BranchOperation::Fetch).unwrap().unwrap().behind, Some(1));
        assert_eq!(git(&checkout, &["rev-parse", "HEAD"]).unwrap(), base);
        assert!(sync(checkout.clone(), "other".into(), "origin/topic".into(), BranchOperation::Pull).is_err());
        assert_eq!(git(&checkout, &["rev-parse", "HEAD"]).unwrap(), base);
        assert_eq!(run(BranchOperation::Pull).unwrap().unwrap().behind, Some(0));
        assert_eq!(git(&checkout, &["rev-parse", "HEAD"]).unwrap(), git(&remote, &["rev-parse", "HEAD"]).unwrap());
    }

    #[test]
    fn branch_footer_tracks_local_refs_without_fetching() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(read(path).is_none());
        git(path, &["init", "-b", "trunk"]).unwrap();
        let unborn = read(path).unwrap();
        assert_eq!(unborn.branch.as_deref(), Some("trunk"));
        assert!(unborn.commit.is_none() && unborn.ahead.is_none());
        git(path, &["commit", "--allow-empty", "-m", "base"]).unwrap();
        git(path, &["remote", "add", "upstream", "."]).unwrap();
        git(path, &["update-ref", "refs/remotes/upstream/trunk", "HEAD"]).unwrap();
        git(path, &["symbolic-ref", "refs/remotes/upstream/HEAD", "refs/remotes/upstream/trunk"]).unwrap();
        git(path, &["checkout", "-b", "topic", "--track", "upstream/trunk"]).unwrap();
        let synced = read(path).unwrap();
        assert_eq!((synced.ahead, synced.behind), (Some(0), Some(0)));
        assert_eq!(synced.default_branch.as_deref(), Some("trunk"));
        assert_eq!(synced.upstream.as_deref(), Some("upstream/trunk"));
        assert_eq!(synced.commit.unwrap().len(), 8);
        git(path, &["commit", "--allow-empty", "-m", "local"]).unwrap();
        assert_eq!(read(path).unwrap().ahead, Some(1));
        git(path, &["update-ref", "refs/remotes/upstream/trunk", "HEAD"]).unwrap();
        git(path, &["reset", "--soft", "HEAD~1"]).unwrap();
        assert_eq!(read(path).unwrap().behind, Some(1));
        git(path, &["checkout", "--detach"]).unwrap();
        assert!(read(path).unwrap().branch.is_none());
    }
}

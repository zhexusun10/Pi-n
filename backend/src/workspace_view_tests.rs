use super::*;

#[path = "workspace_view_tests/composition.rs"]
mod composition;

#[path = "workspace_view_tests/environment.rs"]
mod environment;

#[path = "workspace_view_tests/git_metadata.rs"]
mod git_metadata;

#[cfg(target_os = "macos")]
#[path = "workspace_view_tests/macos_paths.rs"]
mod macos_paths;

#[path = "workspace_view_tests/materialization.rs"]
mod materialization;

#[path = "workspace_view_tests/publication.rs"]
mod publication;

#[path = "workspace_view_tests/snapshot_capture.rs"]
mod snapshot_capture;

#[path = "workspace_view_tests/snapshot_recovery.rs"]
mod snapshot_recovery;

const RUN_ID: &str = "48b8e1d1-2428-42a2-9b28-9d90f631f9d1";

mod environment_probe {
    include!("workspace_view/environment_probe.rs");
}

fn source(temp: &tempfile::TempDir) -> PathBuf {
    let root = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    workspace::git(&root, &["init", "-q"]).unwrap();
    workspace::project_git(
        &root,
        &["symbolic-ref", "HEAD", "refs/heads/feature/current"],
    )
    .unwrap();
    workspace::project_git(&root, &["config", "user.name", "Project Author"]).unwrap();
    workspace::project_git(&root, &["config", "user.email", "project@example.invalid"]).unwrap();
    workspace::project_git(&root, &["config", "core.autocrlf", "false"]).unwrap();
    fs::write(root.join("tracked.txt"), "committed\n").unwrap();
    workspace::git(&root, &["add", "tracked.txt"]).unwrap();
    workspace::git(&root, &["commit", "-qm", "project history"]).unwrap();
    root
}
// Repositories created outside `source` are committed to directly, so they need
// an explicit author identity: CI runners have no global Git identity.
fn configure_author(repo: &Path) {
    workspace::project_git(repo, &["config", "user.name", "Project Author"]).unwrap();
    workspace::project_git(repo, &["config", "user.email", "project@example.invalid"]).unwrap();
    workspace::project_git(repo, &["config", "core.autocrlf", "false"]).unwrap();
}
fn slot(temp: &tempfile::TempDir, name: &str) -> PathBuf {
    temp.path()
        .join(".pi-n-worktrees")
        .join(RUN_ID)
        .join(name)
}
fn bytes(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap()
}

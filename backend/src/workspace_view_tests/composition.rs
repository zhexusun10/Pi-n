use super::*;

#[test]
fn fan_in_preserves_each_parents_staging_without_committing_it_to_user_history() {
    let temp = tempfile::tempdir().unwrap();
    let source = source(&temp);
    let base = workspace::snapshot_repository(&source).unwrap();
    let a = slot(&temp, "staging-a");
    let b = slot(&temp, "staging-b");
    workspace::prepare(&source, &a, &base, &[]).unwrap();
    workspace::prepare(&source, &b, &base, &[]).unwrap();
    fs::write(a.join("a.txt"), "staged a").unwrap();
    workspace::project_git(&a, &["add", "a.txt"]).unwrap();
    fs::write(b.join("b.txt"), "staged b").unwrap();
    workspace::project_git(&b, &["add", "b.txt"]).unwrap();
    let ah = workspace::snapshot_node(&a, &source, "a").unwrap();
    let bh = workspace::snapshot_node(&b, &source, "b").unwrap();
    let target = slot(&temp, "staging-join");
    workspace::prepare(&source, &target, &base, &[ah, bh]).unwrap();
    assert_eq!(
        workspace::project_git(&target, &["diff", "--cached", "--name-only"]).unwrap(),
        "a.txt\nb.txt"
    );
    assert_eq!(
        workspace::project_git(&target, &["log", "--all", "--format=%s"]).unwrap(),
        "project history"
    );
}

#[test]
fn fan_in_and_publication_keep_deleted_intent_to_add_without_recreating_files() {
    let temp = tempfile::tempdir().unwrap();
    let source = source(&temp);
    let user_index = bytes(&source.join(".git/index"));
    let base = workspace::snapshot_repository(&source).unwrap();
    let a = slot(&temp, "intent-a");
    let b = slot(&temp, "intent-b");
    workspace::prepare(&source, &a, &base, &[]).unwrap();
    workspace::prepare(&source, &b, &base, &[]).unwrap();
    let intent_names = ["missing intent", "Missing intent"];
    for name in intent_names {
        fs::write(a.join(name), "unfinished\n").unwrap();
        workspace::project_git(
            &a,
            &[
                "-c",
                "core.ignorecase=false",
                "add",
                "-N",
                "--chmod=+x",
                "--",
                name,
            ],
        )
        .unwrap();
        fs::remove_file(a.join(name)).unwrap();
    }
    fs::write(b.join("other.txt"), "other staged work\n").unwrap();
    workspace::project_git(&b, &["add", "other.txt"]).unwrap();
    let ah = workspace::snapshot_node(&a, &source, "intent-a").unwrap();
    let bh = workspace::snapshot_node(&b, &source, "intent-b").unwrap();
    let target = slot(&temp, "intent-join");
    workspace::prepare(&source, &target, &base, &[ah.clone(), bh.clone()]).unwrap();
    let published =
        crate::graph_merge::merge_graph(&source, &[ah, bh], || panic!("no conflict")).unwrap();
    let follow = slot(&temp, "intent-follow");
    workspace::prepare(&source, &follow, &published, &[]).unwrap();
    for path in [&target, &follow] {
        let staged = workspace::project_git(path, &["ls-files", "--stage"]).unwrap();
        let visible = workspace::project_git(
            path,
            &[
                "diff",
                "--cached",
                "--ita-visible-in-index",
                "--name-only",
                "-z",
            ],
        )
        .unwrap();
        let invisible = workspace::project_git(
            path,
            &[
                "diff",
                "--cached",
                "--ita-invisible-in-index",
                "--name-only",
                "-z",
            ],
        )
        .unwrap();
        for name in intent_names {
            assert!(fs::symlink_metadata(path.join(name)).is_err());
            assert!(staged.contains(&format!(
                "100755 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 0\t{name}"
            )));
            assert!(visible.split('\0').any(|candidate| candidate == name));
            assert!(!invisible.split('\0').any(|candidate| candidate == name));
        }
    }
    assert!(intent_names.iter().all(|name| !source.join(name).exists()));
    assert_eq!(bytes(&source.join("other.txt")), b"other staged work\n");
    assert_eq!(bytes(&source.join(".git/index")), user_index);
    verify_result(&follow, &source, &published).unwrap();
}

#[test]
fn fan_in_merges_real_task_commits_not_graph_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let source = source(&temp);
    let base = workspace::snapshot_repository(&source).unwrap();
    let mut results = Vec::new();
    for label in ["a", "b"] {
        let path = slot(&temp, label);
        workspace::prepare(&source, &path, &base, &[]).unwrap();
        fs::write(path.join(label), label).unwrap();
        workspace::project_git(&path, &["add", label]).unwrap();
        workspace::project_git(&path, &["commit", "-qm", &format!("task {label}")]).unwrap();
        results.push(workspace::snapshot_node(&path, &source, label).unwrap());
    }
    let target = slot(&temp, "commit-join");
    workspace::prepare(&source, &target, &base, &results).unwrap();
    let log = workspace::project_git(&target, &["log", "--all", "--format=%s"]).unwrap();
    for label in ["task a", "task b", "project history"] {
        assert!(log.contains(label), "{log}");
    }
    assert!(!log.contains("snapshot"), "{log}");
    for head in results {
        assert!(workspace::project_git(&target, &["cat-file", "-e", &head]).is_err());
    }
    assert!(workspace::project_git(&target, &["status", "--porcelain"])
        .unwrap()
        .is_empty());
}

#[cfg(windows)]
#[test]
fn windows_long_path_fan_in_prepares_after_conflict_and_retry() {
    use std::os::windows::ffi::OsStrExt;
    let temp = tempfile::tempdir().unwrap();
    let source = source(&temp);
    let base = workspace::snapshot_repository(&source).unwrap();
    // A long authored path (not a generated artifact name, which the runtime
    // no longer collects).
    let mut relative = PathBuf::from("UI/deep");
    while source.join(&relative).as_os_str().encode_wide().count() < 280 {
        relative.push("nested-dependency");
    }
    relative.push("index.js");
    let name = name(&relative).unwrap();
    let mut parents = Vec::new();
    for label in ["left", "right"] {
        let path = slot(&temp, label);
        workspace::prepare(&source, &path, &base, &[]).unwrap();
        fs::create_dir_all(path.join(&relative).parent().unwrap()).unwrap();
        fs::write(path.join(&relative), format!("{label}\n")).unwrap();
        parents.push(workspace::snapshot_node(&path, &source, label).unwrap());
    }
    let target = slot(&temp, "long-path-join");
    let error = workspace::prepare_with_merger(&source, &target, &base, &parents, || {
        Err("injected interrupted conflict repair".into())
    })
    .unwrap_err();
    assert!(error.contains("injected interrupted conflict repair"));
    assert!(target.join(&relative).is_file());

    let mut repairs = 0;
    let head = workspace::prepare_with_merger(&source, &target, &base, &parents, || {
        repairs += 1;
        // Like the real Merger, repair through the canonical (extended) cwd.
        let canonical = target.canonicalize().unwrap();
        fs::write(canonical.join(&relative), "resolved\n").unwrap();
        workspace::git(&canonical, &["add", "-f", "--", &name])?;
        workspace::git(&canonical, &["commit", "--no-edit"])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(repairs, 1);
    assert_eq!(bytes(&target.join(&relative)), b"resolved\n");
    validate_ready(&target, &source).unwrap();
    verify_result(&target, &source, &head).unwrap();
    for parent in &parents {
        workspace::verify_prepared_ancestor(&target, parent).unwrap();
    }
    // Import the result as Runtime does before passing it to the next node.
    let result = workspace::snapshot_node(&target, &source, "long-path-join").unwrap();
    let next = slot(&temp, "long-path-next");
    workspace::prepare(&source, &next, &result, &[]).unwrap();
    validate_ready(&next, &source).unwrap();
    assert_eq!(bytes(&next.join(&relative)), b"resolved\n");
}

#[test]
fn merger_import_accepts_written_resolution_but_not_a_noop() {
    for project_git in [false, true] {
        check_written_resolution(project_git);
    }
}

fn check_written_resolution(project_git: bool) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("file"), "base\n").unwrap();
    fs::write(source.join("binary"), b"\0base").unwrap();
    if project_git {
        workspace::git(&source, &["init", "-q"]).unwrap();
        workspace::git(&source, &["add", "file", "binary"]).unwrap();
        workspace::git(&source, &["commit", "-qm", "project"]).unwrap();
    }
    let base = workspace::snapshot_repository(&source).unwrap();
    let mut results = Vec::new();
    for label in ["a", "b"] {
        let path = slot(&temp, label);
        workspace::prepare(&source, &path, &base, &[]).unwrap();
        fs::write(path.join("file"), format!("{label}\n")).unwrap();
        fs::write(path.join("binary"), format!("\0{label}")).unwrap();
        results.push(workspace::snapshot_node(&path, &source, label).unwrap());
    }
    let target = slot(&temp, "plain-conflict-join");
    assert!(workspace::prepare(&source, &target, &base, &results).is_err());
    prepare_conflicts(&source, &target).unwrap();
    let error = import_resolution(&target).unwrap_err().to_string();
    assert!(
        error.contains("no explicit resolution") && error.contains("git add -f -- "),
        "{error}"
    );
    assert!(
        !workspace::git(&target, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap()
            .is_empty()
    );
    // A binary conflict often has one side's bytes in the working file. A
    // timestamp change is not a decision to keep that side.
    let binary = target.join("binary");
    let modified = fs::metadata(&binary).unwrap().modified().unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&binary)
        .unwrap()
        .set_modified(modified - std::time::Duration::from_secs(10))
        .unwrap();
    fs::write(target.join("file"), "resolved\n").unwrap();
    let error = import_resolution(&target).unwrap_err().to_string();
    assert!(
        error.contains("binary") && error.contains("no explicit resolution"),
        "{error}"
    );
    workspace::git(&target, &["rm", "-f", "--cached", "--", "binary"]).unwrap();
    let error = import_resolution(&target).unwrap_err().to_string();
    assert!(error.contains("binary") && error.contains("does not match its staged resolution"), "{error}");
    workspace::git(&target, &["add", "-f", "--", "binary"]).unwrap();

    // Validation may stage an incomplete write before it reports the markers.
    // A subsequent repair still needs only a write, not an extra git add.
    fs::write(target.join("file"), "<<<<<<< leftover\n").unwrap();
    let error = import_resolution(&target).unwrap_err().to_string();
    assert!(error.contains("leftover conflict marker"), "{error}");
    fs::write(target.join("file"), "resolved  \n\n").unwrap();
    import_resolution(&target).unwrap();
    assert!(
        workspace::git(&target, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        workspace::git_bytes(&target, &["show", ":file"], None, None).unwrap(),
        b"resolved  \n\n"
    );
    assert_eq!(target.join(".git").exists(), project_git);
    if project_git {
        assert_eq!(
            workspace::project_git(&target, &["show", ":file"]).unwrap(),
            "base"
        );
    }
}

#[test]
fn conflict_resolution_allows_directory_replacement_manual_git_resolve_and_retains_conflict_paths() {
    for project_git in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("file"), "base\n").unwrap();
        if project_git {
            workspace::git(&source, &["init", "-q"]).unwrap();
            workspace::git(&source, &["add", "file"]).unwrap();
            workspace::git(&source, &["commit", "-qm", "project"]).unwrap();
        }
        let base = workspace::snapshot_repository(&source).unwrap();
        let mut results = Vec::new();
        for label in ["a", "b"] {
            let path = slot(&temp, label);
            workspace::prepare(&source, &path, &base, &[]).unwrap();
            fs::write(path.join("file"), format!("{label}\n")).unwrap();
            if label == "b" {
                fs::write(
                    path.join("fixture.txt"),
                    "<<<<<<< HEAD\nexample\n=======\nother\n>>>>>>> b\n",
                )
                .unwrap();
            }
            results.push(workspace::snapshot_node(&path, &source, label).unwrap());
        }

        // Replacing a conflicted file with a directory must not fail fatally,
        // and conflict markers inside the replacement directory are still caught.
        let dir_target = slot(&temp, "dir-replace");
        assert!(workspace::prepare(&source, &dir_target, &base, &results).is_err());
        prepare_conflicts(&source, &dir_target).unwrap();
        fs::remove_file(dir_target.join("file")).unwrap();
        fs::create_dir(dir_target.join("file")).unwrap();
        fs::write(dir_target.join("file/index.txt"), "<<<<<<< leftover\n").unwrap();
        let error = import_resolution(&dir_target).unwrap_err().to_string();
        assert!(error.contains("leftover conflict marker"), "{error}");
        // Even after failed validation cleared `U` entries, `.merge-input.json`
        // preserves the original conflict path scope for continuation/retry.
        assert!(workspace::git(&dir_target, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap()
            .is_empty());
        assert_eq!(merge_input_paths(&dir_target).unwrap(), vec!["file".to_string()]);
        fs::write(dir_target.join("file/index.txt"), "resolved module\n").unwrap();
        import_resolution(&dir_target).unwrap();
        assert_eq!(
            workspace::git_bytes(&dir_target, &["show", ":file/index.txt"], None, None).unwrap(),
            b"resolved module\n"
        );

        // Manual `resolved` acknowledgement must work without touching the
        // hidden private graph index, while still checking conflict markers
        // only on the conflicted path (ignoring unrelated fixture files).
        let manual_target = slot(&temp, "manual-resolve");
        assert!(workspace::prepare(&source, &manual_target, &base, &results).is_err());
        prepare_conflicts(&source, &manual_target).unwrap();
        let error = crate::graph_merge::finish_project_resolution(&manual_target, &[])
            .unwrap_err();
        assert!(error.contains("leftover conflict marker"), "{error}");
        fs::write(manual_target.join("file"), "manual fix\n").unwrap();
        crate::graph_merge::finish_project_resolution(&manual_target, &[]).unwrap();
        assert!(workspace::git(&manual_target, &["rev-parse", "--verify", "MERGE_HEAD"]).is_err());
        assert_eq!(
            workspace::git_bytes(&manual_target, &["show", "HEAD:file"], None, None).unwrap(),
            b"manual fix\n"
        );
    }
}

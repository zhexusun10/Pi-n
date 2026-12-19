use super::*;

#[test]
fn dag_admission_does_not_publish_an_unselected_consumers_inputs() {
    let plan = planned(
        &["left", "right", "slow", "short", "critical", "end"],
        &["left", "right", "slow"],
        &[
            ("left", "short"),
            ("right", "short"),
            ("right", "critical"),
            ("critical", "end"),
        ],
    );
    let (_temp, source, mut rt) = adaptive(false, plan, true, 2);
    let mut jobs = rt.jobs().unwrap();
    assert_eq!(jobs.len(), 2);
    for job in &mut jobs {
        prepare_private(&mut rt, job);
    }
    let left = jobs.remove(
        jobs.iter()
            .position(|j| j.execution.node == "left")
            .unwrap(),
    );
    finish_private(&mut rt, &left, "left.txt", "");
    let mut slow = rt.jobs().unwrap().remove(0);
    assert_eq!(slow.execution.node, "slow");
    prepare_private(&mut rt, &mut slow);
    finish_private(&mut rt, &jobs[0], "right.txt", "");
    // Only one slot is free. A conflicting edit on the short path must
    // not be in the critical consumer's publication.
    fs::write(source.join("left.txt"), "external").unwrap();
    assert!(rt.jobs().unwrap().is_empty());
    let heads = &rt.state.publication.as_ref().unwrap().heads;
    assert_eq!(heads, &[rt.state.nodes["right"].head.clone().unwrap()]);
    deliver_batch(&mut rt);
    assert_eq!(
        fs::read_to_string(source.join("left.txt")).unwrap(),
        "external"
    );
    let critical = rt.jobs().unwrap();
    assert_eq!(critical.len(), 1);
    assert_eq!(critical[0].execution.node, "critical");
    assert!(critical[0].source_direct);
    assert!(rt.jobs().unwrap().is_empty());
    assert_eq!(rt.state.phase, "running");
    assert_eq!(rt.state.nodes["short"].status, "waiting");
}

#[test]
fn dag_admission_an_unselected_snapshot_does_not_drain_active_source_writers() {
    let plan = planned(
        &["slow", "root", "private", "shared", "end"],
        &["private"],
        &[("root", "private"), ("root", "shared"), ("shared", "end")],
    );
    let (_temp, source, mut rt) = adaptive(false, plan, true, 2);
    let jobs = rt.jobs().unwrap();
    let root = jobs.iter().find(|j| j.execution.node == "root").unwrap();
    let slow = jobs.iter().find(|j| j.execution.node == "slow").unwrap();
    fs::write(source.join("root.txt"), "done").unwrap();
    finish_shared(&mut rt, root, "");
    let next = rt.jobs().unwrap();
    assert_eq!(next.len(), 1, "only the private sibling needs a snapshot");
    assert!(next[0].source_direct);
    assert_eq!(next[0].execution.node, "shared");
    assert_eq!(rt.state.nodes["slow"].status, "running");
    assert!(rt.latest_source_head().is_empty());

    finish_shared(&mut rt, &next[0], "");
    // The pending capture now has priority. Drain before taking the snapshot.
    assert!(rt.jobs().unwrap().is_empty());
    finish_shared(&mut rt, slow, "");
    let mut next = rt.jobs().unwrap();
    let private = next.iter_mut().find(|j| !j.source_direct).unwrap();
    prepare_private(&mut rt, private);
    assert!(Path::new(&private.execution.worktree)
        .join("root.txt")
        .exists());
}

#[test]
fn dag_admission_backfills_shared_work_when_private_storage_is_full() {
    for slots in [1, 2] {
        let plan = planned(&["private", "shared"], &["private"], &[]);
        let (_temp, source, mut rt) = adaptive(false, plan, true, slots);
        let volume = Uuid::new_v4().as_u128() as u64;
        workspace::TEST_DISK_SPACE.set(Some((volume, 0)));
        let mut preflight = BatchPreflight::default();
        let mut jobs = Vec::new();
        rt.collect_dispatch(
            DispatchMode::Normal,
            &[],
            &mut jobs,
            None,
            Some(&mut preflight),
        )
        .unwrap();
        assert!(jobs.is_empty() && preflight.run_pending());
        rt.collect_dispatch(
            DispatchMode::Normal,
            &[],
            &mut jobs,
            None,
            Some(&mut preflight),
        )
        .unwrap();
        assert!(!preflight.run_pending());
        let blocked = rt.state.paused;
        workspace::TEST_DISK_SPACE.set(None);
        assert!(!blocked, "an independent source job needs no checkout");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].execution.node, "shared");
        assert!(jobs[0].source_direct);
        assert_eq!(rt.state.nodes["private"].status, "waiting");
        assert!(rt.latest_source_head().is_empty());
        fs::write(source.join("shared.txt"), "shared").unwrap();
        finish_shared(&mut rt, &jobs[0], "");
        workspace::TEST_DISK_SPACE.set(Some((volume, 0)));
        let idle = rt.jobs().unwrap();
        workspace::TEST_DISK_SPACE.set(None);
        assert!(idle.is_empty() && rt.state.paused);
        rt.pause(false).unwrap();
        let mut private = rt.jobs().unwrap().remove(0);
        assert_eq!(private.execution.node, "private");
        assert!(!private.source_direct);
        prepare_private(&mut rt, &mut private);
        assert!(Path::new(&private.execution.worktree)
            .join("shared.txt")
            .exists());
    }
}

#[test]
fn dag_admission_retry_publication_only_waits_for_overlapping_writers() {
    let plan = planned(&["a", "b", "reader"], &["a", "b"], &[("a", "reader")]);
    let (_temp, source, mut rt) = adaptive(false, plan, true, 2);
    let mut jobs = rt.jobs().unwrap();
    for job in &mut jobs {
        prepare_private(&mut rt, job);
    }
    finish_private(&mut rt, &jobs[0], "a.txt", "");
    assert!(rt.jobs().unwrap().is_empty());
    let pinned = rt.state.publication.as_ref().unwrap().heads.clone();
    rt.emit(EventKind::PublicationFailed {
        error: "interrupted".into(),
    })
    .unwrap();
    let slot = rt.state.executions[1].worktree.clone();
    // A superseded attempt still owns its working directory until it exits,
    // even after the node has been marked dirty for the next attempt.
    for status in ["running", "dirty"] {
        rt.state.nodes.get_mut("b").unwrap().status = status.into();
        for path in [
            source.to_string_lossy().into_owned(),
            jobs[0].execution.worktree.clone(),
        ] {
            rt.state.executions[1].worktree = path;
            assert!(
                rt.retry_publication().is_err(),
                "must reject overlapping writer ({status})"
            );
            assert_eq!(rt.state.phase, "publication_failed");
        }
    }
    rt.state.nodes.get_mut("b").unwrap().status = "running".into();
    rt.state.executions[1].worktree = slot;
    rt.retry_publication().unwrap();
    assert!(
        rt.retry_publication().is_err(),
        "cannot start a second worker"
    );
    assert_eq!(rt.state.publication.as_ref().unwrap().heads, pinned);
    deliver_batch(&mut rt);
    let reader = rt.jobs().unwrap().remove(0);
    assert_eq!(reader.execution.node, "reader");
    assert_eq!(rt.state.nodes["b"].status, "running");
}

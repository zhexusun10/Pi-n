use super::*;

fn finish_file(runtime: &mut Runtime, job: &Job) {
    finish_private(runtime, job, &format!("{}.txt", job.execution.node), "done");
}

fn prepare_only(runtime: &mut Runtime, name: &str) -> Job {
    let mut jobs = runtime.jobs().unwrap();
    assert_eq!(jobs.len(), 1, "expected only {name}");
    let mut job = jobs.remove(0);
    assert_eq!(job.execution.node, name);
    prepare_private(runtime, &mut job);
    job
}

#[test]
fn ancestor_followup_does_not_publish_stale_grandchild() {
    let (_temp, source, mut runtime) = adaptive(
        false,
        graph(
            &["a", "b", "c", "d", "mid", "end", "parallel"],
            &[
                ("a", "mid"),
                ("mid", "end"),
                ("d", "end"),
                ("b", "parallel"),
            ],
        ),
        true,
        8,
    );
    let mut roots = runtime.jobs().unwrap();
    for job in &mut roots {
        prepare_private(&mut runtime, job);
    }
    finish_file(&mut runtime, &roots[0]);
    let mid = prepare_only(&mut runtime, "mid");
    finish_file(&mut runtime, &mid);
    runtime
        .intervene("a", "change the upstream output")
        .unwrap();
    let followup = prepare_only(&mut runtime, "a");
    finish_file(&mut runtime, &roots[3]);
    finish_file(&mut runtime, &roots[1]);
    // Both immediate parents of end are completed, but a may invalidate mid.
    assert_eq!(runtime.state.nodes["mid"].status, "completed");
    let parallel = prepare_only(&mut runtime, "parallel");
    finish_file(&mut runtime, &parallel);
    assert!(runtime.jobs().unwrap().is_empty());
    finish_file(&mut runtime, &followup);
    let updated = prepare_only(&mut runtime, "mid");
    finish_private(&mut runtime, &updated, "new-mid-output.txt", "done");
    let end = prepare_only(&mut runtime, "end");
    let path = Path::new(&end.execution.worktree);
    assert!(path.join("new-mid-output.txt").is_file());
    fs::copy(path.join("a.txt"), path.join("observed.txt")).unwrap();
    finish_file(&mut runtime, &end);
    finish_file(&mut runtime, &roots[2]);
    assert!(runtime.jobs().unwrap().is_empty());
    deliver_batch(&mut runtime);
    for file in ["observed.txt", "a.txt"] {
        assert_eq!(
            fs::read_to_string(source.join(file)).unwrap(),
            "a attempt 2"
        );
    }
    assert!(runtime.state.private_pipeline.is_empty());
}

#[test]
fn retried_ancestor_followup_rechecks_private_descendants_after_restart() {
    let (_temp, source, mut runtime) = adaptive(
        false,
        graph(&["a", "b", "c", "d", "child"], &[("a", "child")]),
        true,
        8,
    );
    let mut roots = runtime.jobs().unwrap();
    for job in &mut roots {
        prepare_private(&mut runtime, job);
    }
    finish_file(&mut runtime, &roots[0]);
    let child = prepare_only(&mut runtime, "child");
    finish_file(&mut runtime, &child);

    runtime.intervene("a", "change the input").unwrap();
    let followup = prepare_only(&mut runtime, "a");
    runtime
        .finish(&followup.execution, Err("provider failed".into()))
        .unwrap();
    for job in &roots[1..] {
        finish_file(&mut runtime, job);
    }
    assert!(runtime.jobs().unwrap().is_empty());
    assert_eq!(runtime.state.phase, "needs_attention");
    let root = runtime.root.clone();
    drop(runtime);
    let mut runtime = Runtime::open(&root).unwrap();
    runtime.resume_node("a").unwrap();
    let retry = prepare_only(&mut runtime, "a");
    assert_eq!(runtime.state.nodes["child"].status, "completed");
    finish_file(&mut runtime, &retry);

    assert_eq!(runtime.state.nodes["child"].status, "dirty");
    let updated = prepare_only(&mut runtime, "child");
    let path = Path::new(&updated.execution.worktree);
    fs::copy(path.join("a.txt"), path.join("observed.txt")).unwrap();
    finish_file(&mut runtime, &updated);
    assert!(runtime.jobs().unwrap().is_empty());
    deliver_batch(&mut runtime);
    assert_eq!(
        fs::read_to_string(source.join("observed.txt")).unwrap(),
        fs::read_to_string(source.join("a.txt")).unwrap()
    );
}

#[test]
fn obsolete_worker_cannot_restore_a_result_or_send_feedback() {
    for success in [true, false] {
        let mut plan = graph(&["a", "review"], &[("a", "review")]);
        plan.edges.push(Edge {
            from: "review".into(),
            to: "a".into(),
            feedback: true,
        });
        let (_temp, _source, mut runtime) = setup(true, plan);
        runtime.approve().unwrap();
        let parent = runtime.jobs().unwrap().remove(0);
        runtime
            .finish(&parent.execution, Ok(("a1".into(), "ok".into())))
            .unwrap();
        let review = runtime.jobs().unwrap().remove(0);
        // Simulate a worker already in flight when its inputs were invalidated.
        runtime
            .emit(EventKind::PlannerWorkspaceSnapshotted {
                execution_id: parent.execution.id,
                head: "a2".into(),
                result: None,
                invalidated: vec!["review".into()],
                detached: false,
            })
            .unwrap();
        let outcome = if success {
            Ok(("obsolete".into(), "fix it\n<FEEDBACK>".into()))
        } else {
            Err("provider failed".into())
        };
        assert!(runtime
            .finish(&review.execution, outcome)
            .unwrap()
            .is_none());
        let replay = runtime.store.load(&runtime.state.run_id).unwrap();
        for state in [&runtime.state, &replay] {
            assert!(state.pending_feedback.is_empty());
            assert!(state
                .superseded_execution_ids
                .contains(&review.execution.id));
            assert_eq!(state.nodes["review"].status, "dirty");
            assert!(state.nodes["review"].head.is_none());
            assert!(!state
                .undelivered_private_heads(None, None)
                .contains("obsolete"));
        }
    }
}

#[test]
fn unrelated_edit_does_not_bypass_feedback_barrier() {
    let mut plan = graph(
        &["a", "b", "c", "d", "child", "review", "later"],
        &[("a", "child"), ("a", "review"), ("d", "later")],
    );
    plan.edges.push(Edge {
        from: "review".into(),
        to: "a".into(),
        feedback: true,
    });
    let (_temp, _source, mut runtime) = adaptive(false, plan, true, 8);
    let mut roots = runtime.jobs().unwrap();
    prepare_private(&mut runtime, &mut roots[0]);
    finish_file(&mut runtime, &roots[0]);
    let child = prepare_only(&mut runtime, "child");
    finish_file(&mut runtime, &child);
    assert!(runtime.jobs().unwrap().is_empty());
    let before = runtime.state.private_batch.clone();
    let mut edited = runtime.state.graph.clone();
    edited.nodes.last_mut().unwrap().task = "unrelated change".into();
    runtime
        .revise_graph(edited, PlanningSummary::default())
        .unwrap();
    // The checkpoint omits events, so it must carry both membership sets.
    let checkpoint = crate::snapshot_view::checkpoint_projection(&runtime.state);
    let restored: Snapshot = serde_json::from_value(checkpoint).unwrap();
    assert_eq!(restored.private_pipeline, BTreeSet::from(["child".into()]));
    assert_eq!(restored.private_batch, before);
    runtime.state = runtime.store.load(&runtime.state.run_id).unwrap();
    assert!(runtime.jobs().unwrap().is_empty());
    assert_eq!(before, runtime.state.private_batch);
    assert_eq!(runtime.state.nodes["review"].status, "waiting");
}

#[test]
fn reworked_pipeline_join_does_not_leak_into_sibling_branch() {
    let (_temp, _source, mut runtime) = adaptive(
        false,
        graph(
            &["a", "b", "c", "d", "join", "sibling"],
            &[
                ("a", "join"),
                ("b", "join"),
                ("a", "sibling"),
                ("c", "sibling"),
            ],
        ),
        true,
        8,
    );
    let mut roots = runtime.jobs().unwrap();
    for job in &mut roots {
        prepare_private(&mut runtime, job);
    }
    finish_file(&mut runtime, &roots[0]);
    finish_file(&mut runtime, &roots[1]);
    let a_head = runtime.state.nodes["a"].head.clone();
    let join = prepare_only(&mut runtime, "join");
    finish_file(&mut runtime, &join);
    let mut edited = runtime.state.graph.clone();
    edited
        .nodes
        .iter_mut()
        .find(|n| n.id == "join")
        .unwrap()
        .task = "rework".into();
    runtime
        .revise_graph(edited, PlanningSummary::default())
        .unwrap();
    runtime.state = runtime.store.load(&runtime.state.run_id).unwrap();
    let rework = prepare_only(&mut runtime, "join");
    assert_eq!(rework.execution.workspace_lineage, ["join"]);
    finish_file(&mut runtime, &rework);
    assert_eq!(a_head, runtime.state.nodes["a"].head);
    finish_file(&mut runtime, &roots[2]);
    let sibling = prepare_only(&mut runtime, "sibling");
    let path = Path::new(&sibling.execution.worktree);
    assert!(path.join("a.txt").is_file() && path.join("c.txt").is_file());
    assert!(!path.join("join.txt").exists() && !path.join("b.txt").exists());
}

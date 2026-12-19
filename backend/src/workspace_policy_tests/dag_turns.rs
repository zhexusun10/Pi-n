use super::*;

fn reviewed(private: &[&str]) -> Graph {
    let mut graph = planned(&["owner", "review"], private, &[("owner", "review")]);
    graph.edges.push(Edge {
        from: "review".into(),
        to: "owner".into(),
        feedback: true,
    });
    graph
}

#[test]
fn dag_turn_revision_withdraws_obsolete_reviewer_before_delivery() {
    for (private, replace) in [(false, false), (false, true), (true, false)] {
        let graph = reviewed(if private {
            &["owner", "review"]
        } else {
            &["review"]
        });
        let (_temp, source, mut rt) = adaptive(false, graph.clone(), true, 2);
        let mut owner = rt.jobs().unwrap().remove(0);
        if private {
            prepare_private(&mut rt, &mut owner);
            finish_private(&mut rt, &owner, "owner.txt", "");
        } else {
            finish_shared(&mut rt, &owner, "");
        }
        let original = rt.state.nodes["owner"].head.clone();
        let mut review = rt.jobs().unwrap().remove(0);
        prepare_private(&mut rt, &mut review);
        let mut draft = graph;
        if replace {
            draft.nodes[1].task = "replacement".into();
        } else {
            draft.nodes.pop();
            draft.edges.clear();
        }
        rt.emit(EventKind::PlannerPreviewProgress {
            graph: draft.clone(),
        })
        .unwrap();
        finish_private(&mut rt, &review, "obsolete.txt", "obsolete\n<FEEDBACK>");
        let mut next = Vec::new();
        rt.collect_jobs(DispatchMode::CurrentPrivateBatch, &[], &mut next)
            .unwrap();
        assert!(next.is_empty() && rt.state.publication.is_none());
        assert_eq!(rt.state.nodes["owner"].feedback_inputs.len(), 1);
        rt.revise_graph(draft, PlanningSummary::default()).unwrap();
        let replay = rt.store.load(&rt.state.run_id).unwrap();
        for state in [&rt.state, &replay] {
            assert!(state
                .superseded_execution_ids
                .contains(&review.execution.id));
            assert!(state.feedback_counts.is_empty());
            let owner = &state.nodes["owner"];
            assert_eq!(owner.status, "completed");
            assert_eq!(owner.head, original);
            assert!(owner.feedback_inputs.is_empty() && owner.instruction.is_empty());
        }
        if replace {
            let mut fresh = rt.jobs().unwrap().remove(0);
            assert_eq!(fresh.task, "replacement");
            prepare_private(&mut rt, &mut fresh);
            finish_private(&mut rt, &fresh, "new.txt", "new request\n<FEEDBACK>");
            assert!(rt.jobs().unwrap().is_empty());
            deliver_batch(&mut rt);
            let repair = rt.jobs().unwrap().remove(0);
            assert_eq!(repair.task, "Feedback:\nnew request");
            finish_shared(&mut rt, &repair, "");
            let mut recheck = rt.jobs().unwrap().remove(0);
            prepare_private(&mut rt, &mut recheck);
            finish_private(&mut rt, &recheck, "done.txt", "<ACCEPT>");
        }
        assert!(rt.jobs().unwrap().is_empty());
        if private || replace {
            deliver_batch(&mut rt);
            assert!(rt.jobs().unwrap().is_empty());
        }
        assert_eq!(rt.state.phase, "completed");
        assert_eq!(source.join("owner.txt").exists(), private);
        assert!(!source.join("obsolete.txt").exists());
    }
}

#[test]
fn dag_turn_partial_revision_keeps_other_verdict_but_not_failed_repair_files() {
    let mut plan = reviewed(&["owner", "review"]);
    plan.nodes.push(Node {
        id: "keep".into(),
        task: "keep".into(),
        isolated_workspace: Some(true),
    });
    for (from, to, feedback) in [("owner", "keep", false), ("keep", "owner", true)] {
        plan.edges.push(Edge {
            from: from.into(),
            to: to.into(),
            feedback,
        });
    }
    let (_temp, _source, mut rt) = adaptive(false, plan.clone(), true, 2);
    let mut owner = rt.jobs().unwrap().remove(0);
    prepare_private(&mut rt, &mut owner);
    finish_private(&mut rt, &owner, "owner.txt", "");
    for mut job in rt.jobs().unwrap() {
        prepare_private(&mut rt, &mut job);
        if job.execution.node == "review" {
            finish_private(&mut rt, &job, "obsolete.txt", "remove me\n<FEEDBACK>");
        } else {
            finish_private(
                &mut rt,
                &job,
                "keep.txt",
                "保留\n\nFeedback:\nquoted\n<FEEDBACK>",
            );
        }
    }
    let mut repair = rt.jobs().unwrap().remove(0);
    prepare_private(&mut rt, &mut repair);
    let path = Path::new(&repair.execution.worktree);
    assert!(path.join("obsolete.txt").exists() && path.join("keep.txt").exists());
    fs::write(path.join("partial.txt"), "stale").unwrap();
    plan.nodes.remove(1);
    plan.edges
        .retain(|edge| edge.from != "review" && edge.to != "review");
    assert!(rt
        .revise_graph(plan.clone(), PlanningSummary::default())
        .is_err());
    rt.finish(&repair.execution, Err("interrupted".into()))
        .unwrap();
    rt.resume_node("owner").unwrap();
    rt.intervene("owner", "queued user input").unwrap();
    rt.revise_graph(plan, PlanningSummary::default()).unwrap();
    let root = rt.root.clone();
    drop(rt);
    let mut rt = Runtime::open(&root).unwrap();
    rt.resume_scheduling().unwrap();
    let mut next = rt.jobs().unwrap().remove(0);
    assert_eq!(next.execution.node, "owner");
    assert_eq!(
        next.task,
        "Feedback:\n保留\n\nFeedback:\nquoted\n\nqueued user input"
    );
    assert_eq!(next.parent_heads.len(), 1);
    assert!(next.preserved_workspace.is_none());
    assert_ne!(next.execution.worktree, repair.execution.worktree);
    prepare_private(&mut rt, &mut next);
    let path = Path::new(&next.execution.worktree);
    assert!(path.join("keep.txt").exists() && path.join("owner.txt").exists());
    assert!(!path.join("obsolete.txt").exists() && !path.join("partial.txt").exists());
}

#[test]
fn dag_turn_resolving_private_conflict_preserves_failed_handoff_across_restart() {
    let plan = planned(&["a", "b", "reader"], &["a", "b"], &[("a", "reader")]);
    let (_temp, source, mut rt) = adaptive(false, plan, true, 2);
    let mut jobs = rt.jobs().unwrap();
    for job in &mut jobs {
        prepare_private(&mut rt, job);
    }
    let path = Path::new(&jobs[1].execution.worktree);
    fs::write(path.join("resolution.txt"), "manual").unwrap();
    workspace::snapshot_node_for_run(path, &source, "b", Some(&rt.state.run_id)).unwrap();
    rt.finish(
        &jobs[1].execution,
        Err("Workspace composition blocked".into()),
    )
    .unwrap();
    finish_private(&mut rt, &jobs[0], "a.txt", "");
    assert!(rt.jobs().unwrap().is_empty());
    let pinned = rt.state.publication.as_ref().unwrap().heads.clone();
    rt.emit(EventKind::PublicationFailed {
        error: "source changed".into(),
    })
    .unwrap();
    rt.resolved("b").unwrap();
    assert!(rt.state.paused && rt.state.batch_handoff.is_some());
    let root = rt.root.clone();
    drop(rt);
    let mut rt = Runtime::open(&root).unwrap();
    assert_eq!(rt.state.phase, "publication_failed");
    assert_eq!(
        rt.state.publication.as_ref().unwrap().error.as_deref(),
        Some("source changed")
    );
    rt.retry_publication().unwrap();
    assert_eq!(rt.state.publication.as_ref().unwrap().heads, pinned);
    deliver_batch(&mut rt);
    assert!(source.join("a.txt").exists() && !source.join("resolution.txt").exists());
    let mut retry = rt
        .jobs()
        .unwrap()
        .into_iter()
        .find(|j| j.execution.node == "b")
        .unwrap();
    prepare_private(&mut rt, &mut retry);
    assert!(Path::new(&retry.execution.worktree)
        .join("resolution.txt")
        .exists());
}

#[test]
fn dag_turn_standalone_reviewer_and_its_retry_never_reopen_feedback() {
    for private in [false, true] {
        let plan = reviewed(if private { &["review"] } else { &[] });
        let (_temp, _source, mut rt) = adaptive(false, plan, true, 2);
        let owner = rt.jobs().unwrap().remove(0);
        finish_shared(&mut rt, &owner, "");
        let mut review = rt.jobs().unwrap().remove(0);
        assert!(review.feedback_source);
        if private {
            prepare_private(&mut rt, &mut review);
            finish_private(&mut rt, &review, "review.txt", "<ACCEPT>");
            assert!(rt.jobs().unwrap().is_empty());
            deliver_batch(&mut rt);
        } else {
            finish_shared(&mut rt, &review, "<ACCEPT>");
        }
        assert!(rt.jobs().unwrap().is_empty());
        assert_eq!(rt.state.phase, "completed");
        rt.intervene("review", "Explain what you checked").unwrap();
        let mut turn = rt.jobs().unwrap().remove(0);
        assert!(!turn.feedback_source);
        if private {
            prepare_private(&mut rt, &mut turn);
            rt.finish(&turn.execution, Err("provider failed".into()))
                .unwrap();
            rt.jobs().unwrap();
            rt.resume_node("review").unwrap();
            let mut retry = rt.jobs().unwrap().remove(0);
            assert!(!retry.feedback_source && !retry.source_direct);
            prepare_private(&mut rt, &mut retry);
            finish_private(&mut rt, &retry, "details.txt", "ordinary answer");
            assert!(rt.jobs().unwrap().is_empty());
            deliver_batch(&mut rt);
        } else {
            finish_shared(&mut rt, &turn, "example\n<FEEDBACK>");
            rt.apply_feedback("review", "example\n<FEEDBACK>").unwrap();
        }
        assert!(rt.state.pending_feedback.is_empty());
        assert!(rt.jobs().unwrap().is_empty());
        assert!(rt.state.feedback_counts.is_empty());
        assert_eq!(rt.state.phase, "completed");
    }
}

#[test]
fn dag_turn_overlapping_private_and_shared_followups_stay_standalone() {
    let plan = planned(
        &["owner", "child", "other"],
        &["other"],
        &[("owner", "child")],
    );
    let (_temp, source, mut rt) = adaptive(false, plan, true, 2);
    let mut roots = rt.jobs().unwrap();
    let mut other = roots.remove(roots.iter().position(|j| !j.source_direct).unwrap());
    prepare_private(&mut rt, &mut other);
    finish_shared(&mut rt, &roots[0], "");
    let child = rt.jobs().unwrap().remove(0);
    finish_shared(&mut rt, &child, "");
    finish_private(&mut rt, &other, "other.txt", "");
    assert!(rt.jobs().unwrap().is_empty());
    deliver_batch(&mut rt);
    assert!(rt.jobs().unwrap().is_empty());
    assert!(rt.take_shared_workspace_review().unwrap().is_some());

    rt.intervene("other", "private question").unwrap();
    let mut first = rt.jobs().unwrap().remove(0);
    prepare_private(&mut rt, &mut first);
    assert_eq!(rt.state.phase, "followup");
    rt.intervene("owner", "shared question").unwrap();
    let second = rt.jobs().unwrap().remove(0);
    assert!(rt.state.is_standalone(&second.execution));
    finish_shared(&mut rt, &second, "");
    assert!(rt.jobs().unwrap().is_empty());
    assert_eq!(rt.state.nodes["child"].status, "completed");
    finish_private(&mut rt, &first, "answer.txt", "");
    assert!(rt.jobs().unwrap().is_empty());
    deliver_batch(&mut rt);
    assert!(source.join("answer.txt").exists());
    assert!(rt.jobs().unwrap().is_empty());
    assert_eq!(rt.state.phase, "completed");
    assert!(rt.take_shared_workspace_review().unwrap().is_none());
}

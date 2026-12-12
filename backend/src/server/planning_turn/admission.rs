//! Validate the selected Run and retained draft before allocating an attempt.
use super::*;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnKind {
    New,
    InitialRetry,
    Revision,
    Review,
}

impl TurnKind {
    pub fn initial(self) -> bool {
        matches!(self, Self::New | Self::InitialRetry)
    }
}

pub(super) struct RetainedDraft {
    pub session_dir: PathBuf,
    pub session_id: String,
    pub graph: Vec<u8>,
}

pub(super) struct Admitted {
    pub request: TurnRequest,
    pub kind: TurnKind,
    pub root: PathBuf,
    pub repository: PathBuf,
    pub source: Arc<Mutex<()>>,
    pub original_graph: Option<Graph>,
    pub continuation: Option<RetainedDraft>,
    pub started: Instant,
    pub created_at: u64,
}

pub(super) fn admit(lifecycle: &Lifecycle, mut request: TurnRequest) -> ApiResult<Admitted> {
    let (kind, original_graph, root) = {
        let runtime = lifecycle.service.runtime.lock()?;
        let (kind, graph) = bind_run(&runtime, &mut request)?;
        (kind, graph, runtime.root.clone())
    };
    let started = Instant::now();
    let created_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let config = &request.config;
    let repository = PathBuf::from(&config.repository);
    if should_check_plan_goal_admission_size(
        request.revision_run_id.as_deref(),
        kind == TurnKind::InitialRetry,
    ) {
        validate_run_admission_with_size_check(
            &repository,
            config,
            Some(request.mode),
            crate::workspace::cached_check_workspace_size,
        )?;
    } else {
        crate::workspace::validate_binding(&repository)?;
    }
    let source = source_lock(&repository)?;
    {
        let _guard = source.lock()?;
        crate::workspace::validate_binding(&repository)?;
    }
    lifecycle.check_cancelled()?;
    validate_planning_preflight(config, Some(request.mode))?;
    let continuation = if let Some(id) = &request.continue_planning_id {
        let runtime = lifecycle.service.runtime.lock()?;
        if runtime.state.run_id != lifecycle.owner {
            return Err(ApiError::conflict("Run changed during graph revision"));
        }
        validate_continuation(&runtime.state, &request, id)?;
        Some(retained_draft(&runtime, &repository, id)?)
    } else {
        None
    };
    Ok(Admitted {
        request,
        kind,
        root,
        repository,
        source,
        original_graph,
        continuation,
        started,
        created_at,
    })
}

fn bind_run(runtime: &Runtime, request: &mut TurnRequest) -> ApiResult<(TurnKind, Option<Graph>)> {
    let Some(run_id) = &request.revision_run_id else {
        if request.continue_planning_id.is_some() {
            return Err("Select the original Run to continue the Planner".into());
        }
        request.config.feedback_enabled =
            runtime.feedback_enabled(request.config.feedback_enabled)?;
        return Ok((TurnKind::New, None));
    };
    if request.mode != "graph" {
        return Err("Graph revisions require graph mode".into());
    }
    let config = &request.config;
    if runtime.result_writer_active() {
        return Err(ApiError::conflict(
            "Wait for the published result to finish before revising the graph",
        ));
    }
    if runtime.state.run_id != *run_id
        || runtime.state.plan_type.as_deref() != Some("graph")
        || runtime.state.config.as_ref().map(|c| c.repository.as_str())
            != Some(config.repository.as_str())
        || matches!(
            runtime.state.phase.as_str(),
            "publishing" | "merging" | "publication_failed"
        )
    {
        return Err(ApiError::conflict(
            "Graph is no longer available for revision",
        ));
    }
    if let Some(id) = &request.continue_planning_id {
        validate_continuation(&runtime.state, request, id)?;
    }
    let config = &mut request.config;
    let initial = !runtime.state.events.iter().any(|event| {
        matches!(
            event.kind,
            EventKind::Created { .. } | EventKind::GraphRevised { .. }
        )
    });
    // Freeze session-level Planner settings on the Run so mid-session
    // Settings edits only apply to new sessions and never bust the KV cache.
    if let Some(frozen) = runtime.state.config.as_ref() {
        config.feedback_enabled = frozen.feedback_enabled;
        config.post_task_review = frozen.post_task_review;
        config.planner_write_tools = frozen.planner_write_tools;
        if !initial {
            config.isolate_parallel_nodes = frozen.isolate_parallel_nodes;
        }
    }
    let kind = if initial {
        TurnKind::InitialRetry
    } else if request.background_review {
        TurnKind::Review
    } else {
        TurnKind::Revision
    };
    Ok((kind, Some(runtime.state.graph.clone())))
}

fn validate_continuation(state: &Snapshot, request: &TurnRequest, id: &str) -> ApiResult<()> {
    let latest = state
        .planning
        .as_ref()
        .ok_or("No Planner turn to continue")?;
    if request.background_review
        || !is_valid_planning_id(id)
        || request
            .images
            .as_ref()
            .is_some_and(|items| !items.is_empty())
        || latest.planning_id != id
        || latest.status.as_deref() != Some("failed")
        || latest.plan_type.as_deref() != Some("graph")
    {
        return Err("The selected Planner turn is no longer eligible for continuation".into());
    }
    let failure = state
        .events
        .iter()
        .rposition(|event| match &event.kind {
            EventKind::PlanningFailed { planning }
            | EventKind::PlannerTurnAborted { planning }
            | EventKind::PlannerReviewFinished { planning, .. } => {
                planning.planning_id == id && planning.status.as_deref() == Some("failed")
            }
            _ => false,
        })
        .ok_or("The failed Planner turn is not recorded")?;
    if state.events[failure + 1..].iter().any(changes_graph) {
        return Err(ApiError::conflict(
            "The graph changed after this Planner turn; its draft can no longer be resumed safely",
        ));
    }
    Ok(())
}

pub(super) fn changes_graph(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::Created { .. }
            | EventKind::GraphRevised { .. }
            | EventKind::ManualGraphRevised { .. }
            | EventKind::NodeTaskUpdated { .. }
            | EventKind::DraftEdited { .. }
    )
}

fn retained_draft(
    runtime: &Runtime,
    repository: &std::path::Path,
    previous_id: &str,
) -> ApiResult<RetainedDraft> {
    let root = &runtime.root;
    let previous = runtime
        .state
        .planning
        .as_ref()
        .ok_or("Missing Planner turn")?;
    let workspace = PathBuf::from(
        previous
            .worktree
            .as_ref()
            .ok_or("Missing Planner workspace")?,
    );
    // Never silently replay a legacy private turn against source:
    // its edits and draft may depend on unpublished files.
    if previous.workspace_execution_id.is_some()
        || !crate::path_identity::same_path(&workspace, repository)
    {
        return Err("Cannot continue this Planner turn: the workspace policy now uses source. Its private workspace and history are retained; send a new Planner message to work in source.".into());
    }
    if !workspace.is_dir() {
        return Err("The retained Planner workspace is missing".into());
    }
    let (session_dir, session_id) = planner_session_directory_for_workspace(
        root,
        &root.join("planning").join(previous_id),
        repository,
        &workspace,
        Some(&runtime.state),
    )?;
    let has_session = fs::read_dir(&session_dir).ok().is_some_and(|mut entries| {
        entries.any(|entry| {
            entry
                .ok()
                .is_some_and(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        })
    });
    if !has_session {
        return Err("Cannot continue: the Planner session is missing".into());
    }
    validate_planner_continuation_history(&session_dir, &session_id)
        .map_err(|error| ApiError::internal(format!("Cannot continue Planner session: {error}")))?;
    rebind_planner_session(&session_dir, &session_id, &workspace)
        .map_err(|error| ApiError::internal(format!("Cannot rebind Planner session: {error}")))?;
    if stored_planner_session_id(&session_dir, repository, &workspace, &session_id)
        .map_err(|error| ApiError::internal(format!("Cannot continue Planner session: {error}")))?
        .as_deref()
        != Some(session_id.as_str())
    {
        return Err("Cannot continue: the Planner session is missing".into());
    }
    let graph =
        fs::read(session_dir.join(format!("graph-{previous_id}.json"))).map_err(|error| {
            ApiError::internal(format!("Cannot read retained Planner draft: {error}"))
        })?;
    serde_json::from_slice::<Graph>(&graph)
        .map_err(|error| ApiError::internal(format!("Invalid retained Planner draft: {error}")))?;
    Ok(RetainedDraft {
        session_dir,
        session_id,
        graph,
    })
}

//! Run a Planner turn and commit its graph or follow-up.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_goal_internal(
    goal: String,
    config: Config,
    mode: Option<&str>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    revision_run_id: Option<String>,
    service: &Arc<Service>,
    on_route: impl FnMut(&Route),
    on_planner_line: impl FnMut(&str),
) -> PlanningResult {
    plan_goal_internal_with_started(
        goal,
        config,
        mode,
        images,
        revision_run_id,
        service,
        false,
        |_| {},
        on_route,
        on_planner_line,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_goal_internal_with_started(
    goal: String,
    config: Config,
    mode: Option<&str>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    revision_run_id: Option<String>,
    service: &Arc<Service>,
    background_review: bool,
    on_started: impl FnMut(&str),
    on_route: impl FnMut(&Route),
    on_planner_line: impl FnMut(&str),
) -> PlanningResult {
    plan_goal_internal_with_options(
        goal,
        config,
        mode,
        images,
        revision_run_id,
        service,
        background_review,
        None,
        on_started,
        on_route,
        on_planner_line,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_goal_internal_with_options(
    goal: String,
    config: Config,
    mode: Option<&str>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    revision_run_id: Option<String>,
    service: &Arc<Service>,
    background_review: bool,
    continue_planning_id: Option<&str>,
    on_started: impl FnMut(&str),
    on_route: impl FnMut(&Route),
    on_planner_line: impl FnMut(&str),
) -> PlanningResult {
    plan_goal_internal_with_preview(
        goal,
        config,
        mode,
        images,
        revision_run_id,
        service,
        background_review,
        continue_planning_id,
        None,
        on_started,
        on_route,
        on_planner_line,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_goal_internal_with_preview(
    goal: String,
    config: Config,
    mode: Option<&str>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    revision_run_id: Option<String>,
    service: &Arc<Service>,
    background_review: bool,
    continue_planning_id: Option<&str>,
    on_graph_preview: Option<GraphPreviewCallback>,
    mut on_started: impl FnMut(&str),
    mut on_route: impl FnMut(&Route),
    mut on_planner_line: impl FnMut(&str),
) -> PlanningResult {
    if goal.trim().is_empty() {
        return Err(("Enter a goal".into(), None));
    }
    let resolved_mode = resolve_plan_mode(mode).map_err(|error| (error, None))?;
    let mut config = config;
    config.max_feedback = config.max_feedback.min(MAX_FEEDBACK);
    config.max_parallel = config.max_parallel.min(MAX_GRAPH_NODE_WORKERS);
    #[cfg(feature = "fixture")]
    if config.engine != "pi" {
        return Err((
            "Automatic planning requires the Execution Instance Engine".into(),
            None,
        ));
    }
    if revision_run_id.is_none() && service.driving.load(Ordering::SeqCst) {
        return Err(("Another operation is running".into(), None));
    }
    // Allow up to 1.5s if an explicitly interrupted planning process is terminating.
    let mut acquired = false;
    for _ in 0..30 {
        if !service.planning.swap(true, Ordering::SeqCst) {
            acquired = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if !acquired {
        return Err(("Another operation is running".into(), None));
    }
    let service = service.clone();
    let cleanup = service.clone();
    let mut resume_after = false;
    let mut drive_after_commit = false;
    let owner = match service.runtime.lock() {
        Ok(runtime) => {
            if revision_run_id.is_none()
                && (runtime.state.run_id.is_empty() || !runtime.state.events.is_empty())
            {
                Uuid::new_v4().to_string()
            } else {
                runtime.state.run_id.clone()
            }
        }
        Err(error) => {
            cleanup.planning.store(false, Ordering::SeqCst);
            return Err((error.to_string(), None));
        }
    };
    let mut cancellation_guard = PlanningCancellationGuard::new(owner.clone(), cleanup.clone());
    let result = crate::process_control::with_owner(
        &crate::process_control::planning_owner(&owner),
        || {
            (|| {
                let (original_graph, continuation_initial) = if let Some(ref run_id) =
                    revision_run_id
                {
                    if mode != Some("graph") {
                        return Err(("Graph revisions require graph mode".into(), None));
                    }
                    let runtime = service
                        .runtime
                        .lock()
                        .map_err(|error| (error.to_string(), None))?;
                    if runtime.result_writer_active() {
                        return Err(("Wait for the published result to finish before revising the graph".into(), None));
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
                        return Err(("Graph is no longer available for revision".into(), None));
                    }
                    if let Some(id) = continue_planning_id {
                        let latest = runtime
                            .state
                            .planning
                            .as_ref()
                            .ok_or(("No Planner turn to continue".into(), None))?;
                        if background_review
                            || !is_valid_planning_id(id)
                            || images.as_ref().is_some_and(|items| !items.is_empty())
                            || latest.planning_id != id
                            || latest.status.as_deref() != Some("failed")
                            || latest.plan_type.as_deref() != Some("graph")
                        {
                            return Err((
                                "The selected Planner turn is no longer eligible for continuation"
                                    .into(),
                                None,
                            ));
                        }
                        let failure = runtime
                            .state
                            .events
                            .iter()
                            .rposition(|event| match &event.kind {
                                EventKind::PlanningFailed { planning }
                                | EventKind::PlannerTurnAborted { planning }
                                | EventKind::PlannerReviewFinished { planning, .. } => {
                                    planning.planning_id == id
                                        && planning.status.as_deref() == Some("failed")
                                }
                                _ => false,
                            })
                            .ok_or(("The failed Planner turn is not recorded".into(), None))?;
                        if runtime.state.events[failure + 1..].iter().any(|event| {
                            matches!(
                                event.kind,
                                EventKind::Created { .. }
                                    | EventKind::GraphRevised { .. }
                                    | EventKind::ManualGraphRevised { .. }
                                    | EventKind::NodeTaskUpdated { .. }
                                    | EventKind::DraftEdited { .. }
                            )
                        }) {
                            return Err(("The graph changed after this Planner turn; its draft can no longer be resumed safely".into(), None));
                        }
                    }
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
                    (Some(runtime.state.graph.clone()), initial)
                } else {
                    if continue_planning_id.is_some() {
                        return Err((
                            "Select the original Run to continue the Planner".into(),
                            None,
                        ));
                    }
                    // Bind the latest saved Feedback opt-in once when a new session starts.
                    config.feedback_enabled = service
                        .runtime
                        .lock()
                        .map_err(|error| (error.to_string(), None))?
                        .feedback_enabled(config.feedback_enabled)
                        .map_err(|error| (error, None))?;
                    (None, false)
                };
                let service = service.clone();
                let planning_start = std::time::Instant::now();
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let root = service
                    .runtime
                    .lock()
                    .map_err(|error| (error.to_string(), None))?
                    .root
                    .clone();
                let repository = PathBuf::from(&config.repository);
                let repo_str = repository.to_string_lossy().to_string();
                if should_check_plan_goal_admission_size(
                    revision_run_id.as_deref(),
                    continuation_initial,
                ) {
                    validate_run_admission_with_size_check(
                        &repository,
                        &config,
                        Some(resolved_mode),
                        crate::workspace::cached_check_workspace_size,
                    )
                    .map_err(|e| (e, None))?;
                } else {
                    crate::workspace::validate_binding(&repository).map_err(|e| (e, None))?;
                }
                let lock = source_lock(&repository).map_err(|e| (e, None))?;
                {
                    let _source_guard = lock.lock().map_err(|e| (e.to_string(), None))?;
                    crate::workspace::validate_binding(&repository)
                        .map_err(|error| (error, None))?;
                }
                check_planning_cancelled(&owner).map_err(|e| (e, None))?;
                validate_planning_preflight(&config, Some(resolved_mode))
                    .map_err(|error| (error, None))?;
                // Prove the retained session and draft before recording a new turn:
                // a rejected retry must leave the previous attempt retryable.
                let continuation_data = if let Some(previous_id) = continue_planning_id {
                    let runtime = service
                        .runtime
                        .lock()
                        .map_err(|error| (error.to_string(), None))?;
                    let previous = runtime
                        .state
                        .planning
                        .as_ref()
                        .ok_or(("Missing Planner turn".into(), None))?;
                    let workspace = PathBuf::from(
                        previous
                            .worktree
                            .as_ref()
                            .ok_or(("Missing Planner workspace".into(), None))?,
                    );
                    // A retained cwd must not override the current batch policy.
                    // Do not silently relocate an unfinished turn: its private
                    // edits/draft may not have been delivered to source.
                    if runtime.shared_source_workspace()
                        && !crate::path_identity::same_path(&workspace, &repository)
                    {
                        return Err(("Cannot continue this Planner turn: the workspace policy now uses source. Its private workspace and history are retained; send a new Planner message to work in source.".into(), None));
                    }
                    if !workspace.is_dir() {
                        return Err(("The retained Planner workspace is missing".into(), None));
                    }
                    let selected = runtime
                        .planner_continuation_workspace(
                            &workspace,
                            previous.workspace_execution_id.as_deref(),
                        )
                        .map_err(|error| {
                            (format!("Cannot continue Planner workspace: {error}"), None)
                        })?;
                    let (session_dir, session_id) = planner_session_directory_for_workspace(
                        &root,
                        &root.join("planning").join(previous_id),
                        &repository,
                        &workspace,
                        Some(&runtime.state),
                    )
                    .map_err(|error| (error, None))?;
                    let has_session = fs::read_dir(&session_dir).ok().is_some_and(|mut entries| {
                        entries.any(|entry| {
                            entry.ok().is_some_and(|entry| {
                                entry.path().extension().is_some_and(|ext| ext == "jsonl")
                            })
                        })
                    });
                    if !has_session {
                        return Err((
                            "Cannot continue: the Planner session is missing".into(),
                            None,
                        ));
                    }
                    validate_planner_continuation_history(&session_dir, &session_id).map_err(
                        |error| (format!("Cannot continue Planner session: {error}"), None),
                    )?;
                    rebind_planner_session(&session_dir, &session_id, &workspace).map_err(
                        |error| (format!("Cannot rebind Planner session: {error}"), None),
                    )?;
                    if stored_planner_session_id(&session_dir, &repository, &workspace, &session_id)
                        .map_err(|error| {
                            (format!("Cannot continue Planner session: {error}"), None)
                        })?
                        .as_deref()
                        != Some(session_id.as_str())
                    {
                        return Err((
                            "Cannot continue: the Planner session is missing".into(),
                            None,
                        ));
                    }
                    let graph = fs::read(session_dir.join(format!("graph-{previous_id}.json")))
                        .map_err(|error| {
                            (format!("Cannot read retained Planner draft: {error}"), None)
                        })?;
                    serde_json::from_slice::<Graph>(&graph).map_err(|error| {
                        (format!("Invalid retained Planner draft: {error}"), None)
                    })?;
                    Some((workspace, selected, session_dir, session_id, graph))
                } else {
                    None
                };
                let planning_id = Uuid::new_v4().to_string();
                let directory = root.join("planning").join(&planning_id);
                // Persist provisional ownership before the first filesystem write.
                // Startup can reclaim an attempt that never reached PlanningStarted.
                {
                    let runtime = service
                        .runtime
                        .lock()
                        .map_err(|error| (error.to_string(), None))?;
                    runtime
                        .store
                        .remember_cleanup_targets(
                            &owner,
                            &std::collections::BTreeSet::from([crate::cleanup::Target::data(
                                "planning",
                                &planning_id,
                            )]),
                        )
                        .map_err(|error| (error, None))?;
                    crate::attachment_inputs::adopt_for_run(
                        &root,
                        &runtime.store,
                        &owner,
                        &[goal.as_str()],
                    )
                    .map_err(|error| (error, None))?;
                    if let Some(imgs) = images.as_deref() {
                        crate::attachment_inputs::adopt_images_for_run(
                            &root,
                            &runtime.store,
                            &owner,
                            imgs,
                        )
                        .map_err(|error| (error, None))?;
                    }
                }
                fs::create_dir_all(&directory).map_err(|error| (error.to_string(), None))?;
                // Make the retry's draft available before publishing its identity;
                // a crash between PlanningStarted and the Pi launch must not
                // strand the next explicit retry without a graph file.
                if let Some((_, _, session_dir, _, graph)) = &continuation_data {
                    fs::write(session_dir.join(format!("graph-{planning_id}.json")), graph)
                        .map_err(|error| (error.to_string(), None))?;
                }
                fs::write(
                directory.join("request.json"),
                serde_json::to_vec(&serde_json::json!({
                    "formatVersion": 1,
                    "goal": goal, "config": config, "mode": resolved_mode, "revisionRunId": revision_run_id,
                    "runId": owner, "backgroundReview": background_review,
                    "continuePlanningId": continue_planning_id, "continuationInitial": continuation_initial
                }))
                .map_err(|e| (e.to_string(), None))?,
            )
            .map_err(|e| (e.to_string(), None))?;
                // Publish identity before launching Pi; a browser connection does not own planning.
                let mut running = PlanningSummary {
                    planning_id: planning_id.clone(),
                    status: Some("running".into()),
                    created_at: Some(now_ms),
                    repository: Some(repo_str.clone()),
                    plan_type: Some(resolved_mode.to_string()),
                    goal: Some(if background_review {
                        original_graph
                            .as_ref()
                            .map(|graph| graph.original_goal.clone())
                            .unwrap_or_else(|| goal.clone())
                    } else {
                        goal.clone()
                    }),
                    run_id: Some(owner.clone()),
                    worktree: continuation_data.as_ref().map(|(workspace, _, _, _, _)| {
                        crate::native::host_path(workspace)
                            .to_string_lossy()
                            .into_owned()
                    }),
                    workspace_execution_id: continuation_data.as_ref().and_then(
                        |(_, selected, _, _, _)| {
                            selected.as_ref().map(|execution| execution.id.clone())
                        },
                    ),
                    workspace_explicit: continuation_data
                        .as_ref()
                        .is_some_and(|(_, selected, _, _, _)| selected.is_some()),
                    roles: if resolved_mode == "graph" {
                        ["planner"].as_slice()
                    } else {
                        [].as_slice()
                    }
                    .iter()
                    .map(|role| ((*role).to_string(), PlanningRoleMetrics::default()))
                    .collect(),
                    ..Default::default()
                };
                write_planning_summary(&directory, &running).map_err(|error| (error, None))?;
                if revision_run_id.is_none() {
                    let mut runtime = service.runtime.lock().map_err(|e| (e.to_string(), None))?;
                    runtime.state = Snapshot {
                        run_id: owner.clone(),
                        ..Default::default()
                    };
                    runtime
                        .emit(EventKind::PlanningStarted {
                            goal: goal.clone(),
                            config: config.clone(),
                            planning: running.clone(),
                            plan_type: Some(resolved_mode.to_string()),
                        })
                        .map_err(|error| (error, None))?;
                    runtime
                        .store
                        .select_run(Some(&owner))
                        .map_err(|error| (error, None))?;
                }
                if continuation_initial {
                    let initial_goal = original_graph
                        .as_ref()
                        .map(|graph| graph.original_goal.as_str())
                        .filter(|existing| !existing.is_empty())
                        .unwrap_or(&goal)
                        .to_string();
                    service
                        .runtime
                        .lock()
                        .map_err(|e| (e.to_string(), None))?
                        .emit(EventKind::PlanningStarted {
                            goal: initial_goal,
                            config: config.clone(),
                            planning: running.clone(),
                            plan_type: Some("graph".into()),
                        })
                        .map_err(|error| (error, None))?;
                }
                if background_review {
                    let mut runtime = service.runtime.lock().map_err(|e| (e.to_string(), None))?;
                    if runtime.state.phase != "completed"
                        || runtime.state.stop_requested
                        || !runtime
                            .state
                            .nodes
                            .values()
                            .all(|node| node.status == "completed")
                    {
                        return Err(("Run is no longer ready for post-task review".into(), None));
                    }
                    runtime
                        .emit(EventKind::PlannerReviewStarted {
                            planning: running.clone(),
                        })
                        .map_err(|error| (error, None))?;
                }
                // Publish only an identity whose request and initial event are durable.
                on_started(&owner);
                let mut planner_execution_id: Option<String> = None;
                let mut planner_workspace_selected = false;
                let plan_outcome = (|| -> Result<Snapshot, String> {
                    let route_path = directory.join("route.json");
                    let route = Route {
                        plan_type: resolved_mode.into(),
                    };
                    fs::write(&route_path, serde_json::to_string_pretty(&route).unwrap())
                        .map_err(|error| error.to_string())?;
                    on_route(&route);
                    running.plan_type = Some(route.plan_type.clone());
                    let _ = write_planning_summary(&directory, &running);
                    if revision_run_id.is_none() {
                        service.runtime.lock().map_err(|e| e.to_string())?.emit(
                            EventKind::Routed {
                                plan_type: route.plan_type.clone(),
                                images: None,
                            },
                        )?;
                    }
                    // Private-workspace admission belongs to the actual dispatch
                    // batch. A graph's width does not select its workspace policy.
                    let mut planner_metrics = None;
                    let graph = match route.plan_type.as_str() {
                        "serial" => Graph {
                            original_goal: goal.clone(),
                            nodes: vec![Node {
                                id: "task".into(),
                                task: goal.clone(),
                            }],
                            edges: Vec::new(),
                        },
                        "graph" => {
                            // The planning gate prevents new dispatch/publication.
                            let (selected, planner_context_required, continuation_workspace) =
                                if revision_run_id.is_some() && !background_review {
                                    check_planning_cancelled(&owner)?;
                                    let runtime =
                                        service.runtime.lock().map_err(|e| e.to_string())?;
                                    if runtime.state.run_id != owner {
                                        return Err("Run changed during workspace selection".into());
                                    }
                                    let context_required =
                                        planner_followup_context_required(&runtime.state);
                                    if let Some((workspace, selected, _, _, _)) = &continuation_data
                                    {
                                        (
                                            selected.clone(),
                                            context_required,
                                            Some(workspace.clone()),
                                        )
                                    } else {
                                        let selected = if context_required {
                                            runtime.planner_workspace()?
                                        } else {
                                            None
                                        };
                                        (selected, context_required, None)
                                    }
                                } else {
                                    (None, false, None)
                                };
                            let mut planner_workspace =
                                continuation_workspace.unwrap_or_else(|| {
                                    selected
                                        .as_ref()
                                        .map(|execution| PathBuf::from(&execution.worktree))
                                        .unwrap_or_else(|| repository.clone())
                                });
                            let planner_workspace_targets = if revision_run_id.is_some() {
                                let runtime =
                                    service.runtime.lock().map_err(|e| e.to_string())?;
                                planner_switchable_workspace_targets(
                                    &runtime,
                                    &planner_workspace,
                                    planner_context_required,
                                    None,
                                )?
                            } else {
                                source_only_workspace_catalog(
                                    &repository,
                                    "the graph has not been approved for execution yet; no node workspaces exist",
                                )
                            };
                            let planner_workspace_targets_file = planner_workspace_targets_path(&directory);
                            crate::path_safety::write_file_no_follow(
                                &planner_workspace_targets_file,
                                &serde_json::to_vec(&planner_workspace_targets).map_err(|e| e.to_string())?,
                            )?;
                            let grants = planner_workspace_grants(
                                &planner_workspace,
                                &planner_workspace_targets,
                            );
                            fs::write(
                                directory.join("planner-workspace-grants.json"),
                                serde_json::to_vec(&grants).map_err(|e| e.to_string())?,
                            )
                            .map_err(|e| e.to_string())?;
                            planner_execution_id =
                                selected.as_ref().map(|execution| execution.id.clone());
                            running.worktree = Some(
                                crate::native::host_path(&planner_workspace)
                                    .to_string_lossy()
                                    .into_owned(),
                            );
                            running.workspace_execution_id =
                                selected.as_ref().map(|execution| execution.id.clone());
                            running.workspace_explicit = selected.is_some();
                            write_planning_summary(&directory, &running)?;
                            fs::write(
                                directory.join("planner-workspace"),
                                planner_workspace.to_string_lossy().as_bytes(),
                            )
                            .map_err(|e| e.to_string())?;
                            service.runtime.lock().map_err(|e| e.to_string())?.emit(
                                EventKind::PlannerWorkspaceSelected {
                                    planning: running.clone(),
                                },
                            )?;
                            planner_workspace_selected = true;
                            let planner_model_cfg =
                                PiModelConfig::resolve(PiRole::Planner, &config);
                            let planner_config = planner_model_cfg.effective_config(&config);
                            // The live progress fold reports the model that actually
                            // answered, so session details never show an empty model
                            // while the turn is still streaming.
                            if let Some(role) = running.roles.get_mut("planner") {
                                role.model = planner_config.model.clone();
                            }
                            let planner_system_prompt = planner_system_prompt(
                                &std::env::var("PLANNER_SYSTEM_PROMPT")
                                    .unwrap_or_else(|_| PLANNER_PROMPT.trim().to_string()),
                                planner_config.post_task_review,
                            )?;
                            let planner_goal = if continue_planning_id.is_none()
                                && !background_review
                                && images.as_deref().is_some_and(|imgs| !imgs.is_empty())
                            {
                                if Uuid::parse_str(&owner).is_ok() {
                                    service
                                        .runtime
                                        .lock()
                                        .map_err(|error| error.to_string())?
                                        .store
                                        .remember_cleanup_targets(
                                            &owner,
                                            &std::collections::BTreeSet::from([
                                                crate::cleanup::Target::data(
                                                    crate::attachment_inputs::BUCKET,
                                                    &owner,
                                                ),
                                            ]),
                                        )?;
                                }
                                let stored_images = crate::attachment_inputs::store_run_images(
                                    &root,
                                    &owner,
                                    images.as_deref().unwrap_or_default(),
                                )?;
                                crate::attachment_inputs::prepend_mentions(&stored_images, &goal)
                            } else {
                                goal.clone()
                            };
                            let (task, is_followup) = {
                                let mut runtime =
                                    service.runtime.lock().map_err(|error| error.to_string())?;
                                let is_approved = runtime.state.approved;
                                let is_followup = !background_review
                                    && revision_run_id.is_some()
                                    && is_approved
                                    && planner_context_required;
                                let include_rework_note = continue_planning_id.is_none()
                                    && planner_rework_note_pending(
                                        &runtime.state,
                                        revision_run_id.as_deref(),
                                    );
                                let task = if continue_planning_id.is_some() {
                                    "__pi_n_continue_interrupted__".to_string()
                                } else if background_review {
                                    post_task_review_task(include_rework_note)
                                } else if include_rework_note {
                                    planner_followup_prompt_text(
                                        &planner_goal,
                                        &runtime.state,
                                        true,
                                    )
                                } else {
                                    planner_goal
                                };
                                // Reviews and follow-ups share the one-shot marker.
                                if include_rework_note {
                                    runtime.emit(EventKind::PlannerReworkNoteInjected)?;
                                }
                                (task, is_followup)
                            };
                            let mut planner_extra_args = Vec::new();
                            if let Some(thinking) = &planner_model_cfg.thinking {
                                planner_extra_args.push("--thinking");
                                planner_extra_args.push(thinking.as_str());
                            }
                            let (planner_session_dir, planner_session_id) = if let Some((
                                _,
                                _,
                                session_dir,
                                session_id,
                                _,
                            )) =
                                &continuation_data
                            {
                                (session_dir.clone(), session_id.clone())
                            } else {
                                let runtime =
                                    service.runtime.lock().map_err(|error| error.to_string())?;
                                planner_session_directory_for_workspace(
                                    &root,
                                    &directory,
                                    &repository,
                                    &planner_workspace,
                                    Some(&runtime.state),
                                )?
                            };
                            // Pi accepts a header-only file without a resume warning.
                            // An existing review conversation must retain its original
                            // user turn; manual graphs may have no Planner session yet.
                            let has_session = planner_session_dir.is_dir()
                                && fs::read_dir(&planner_session_dir)
                                    .map_err(|error| error.to_string())?
                                    .filter_map(Result::ok)
                                    .any(|entry| {
                                        entry.path().extension().is_some_and(|ext| ext == "jsonl")
                                            && entry.file_type().is_ok_and(|kind| kind.is_file())
                                    });
                            if background_review && has_session {
                                validate_planner_continuation_history(
                                    &planner_session_dir,
                                    &planner_session_id,
                                )
                                .map_err(|error| {
                                    format!("Cannot review Planner session: {error}")
                                })?;
                            }
                            rebind_planner_session(
                                &planner_session_dir,
                                &planner_session_id,
                                &planner_workspace,
                            )?;
                            // Keep Graph IR and conversation logs out of project snapshots.
                            fs::create_dir_all(&planner_session_dir).map_err(|e| e.to_string())?;
                            let graph_path =
                                planner_session_dir.join(format!("graph-{planning_id}.json"));
                            let graph_bytes = if let Some((_, _, _, _, graph)) = &continuation_data
                            {
                                graph.clone()
                            } else {
                                serde_json::to_vec(&original_graph.clone().unwrap_or_else(|| {
                                    Graph {
                                        original_goal: goal.clone(),
                                        ..Graph::default()
                                    }
                                }))
                                .map_err(|e| e.to_string())?
                            };
                            fs::write(&graph_path, graph_bytes).map_err(|e| e.to_string())?;
                            let mut turn_metrics = PlanningRoleMetrics {
                                model: planner_config.model.clone(),
                                ..Default::default()
                            };
                            // Runtime rejects removing a node whose result this run
                            // already published. Tell the Planner at the tool boundary
                            // so it reworks the task instead of losing the turn.
                            let unremovable_nodes = revision_run_id
                                .as_ref()
                                .and_then(|run_id| {
                                    let runtime = service.runtime.lock().ok()?;
                                    (runtime.state.run_id == *run_id)
                                        .then(|| runtime.published_node_ids())
                                })
                                .unwrap_or_default();
                            // Each attempt retains its own stream/metrics for recovery;
                            // only Pi's private conversation directory is shared.
                            let mut planner_log = fs::File::create(directory.join("planner.jsonl"))
                                .map_err(|e| e.to_string())?;
                            crate::file_changes::reset_planning(&owner, &planning_id);
                            let mut planning_worktree =
                                planner_workspace.to_string_lossy().into_owned();
                            let mut log_error = None;
                            let mut planner_snapshot_files = Vec::new();
                            check_planning_cancelled(&owner)?;
                            let planner_rpc_guard = bound_server_port_value()
                                .map(|port| {
                                    register_planner_rpc(
                                        port,
                                        service.clone(),
                                        owner.clone(),
                                        revision_run_id.clone(),
                                        graph_path.clone(),
                                        config.feedback_enabled,
                                        background_review,
                                        on_graph_preview.clone(),
                                    )
                                })
                                .transpose()?;
                            let mut planner_env = vec![
                                ("PI_N_MODE", "planner".into()),
                                (
                                    "PI_N_CONTINUE_INTERRUPTED",
                                    continue_planning_id.is_some().to_string(),
                                ),
                                (
                                    "PI_N_PLANNER_RUN_ID",
                                    revision_run_id.clone().unwrap_or_default(),
                                ),
                                ("PI_N_PLANNER_FOLLOWUP", is_followup.to_string()),
                                (
                                    "PI_N_PLANNER_WORKSPACES",
                                    planner_workspace_targets.to_string(),
                                ),
                                (
                                    "PI_N_PLANNER_WORKSPACES_FILE",
                                    planner_workspace_targets_file.to_string_lossy().into(),
                                ),
                                ("PI_N_ACTIVE_RUN_ID", owner.clone()),
                                ("PI_N_GRAPH_PATH", graph_path.to_string_lossy().into()),
                                (
                                    "PI_N_COMPILER_PATH",
                                    std::env::current_exe()
                                        .map_err(|error| error.to_string())?
                                        .to_string_lossy()
                                        .into(),
                                ),
                                (
                                    "PI_N_UNREMOVABLE_NODES",
                                    serde_json::to_string(&unremovable_nodes)
                                        .unwrap_or_else(|_| "[]".into()),
                                ),
                            ];
                            if let Some(guard) = &planner_rpc_guard {
                                planner_env.push(("PI_N_PLANNER_RPC_URL", guard.url().to_owned()));
                                planner_env
                                    .push(("PI_N_PLANNER_RPC_TOKEN", guard.token().to_owned()));
                            }
                            let has_planner_rpc = planner_rpc_guard.is_some();
                            let planner_start = std::time::Instant::now();
                            let launch_workspace = planner_workspace.clone();
                            let planner_result = run_pi(
                                PiRequest {
                                    role: PiRole::Planner,
                                    config: &planner_config,
                                    cwd: &launch_workspace,
                                    task: &task,
                                    session_dir: &planner_session_dir,
                                    extension: Some(&service.extension),
                                    tools: Some("edit_graph,read_graph,read,bash,write,edit"),
                                    session_id: Some(&planner_session_id),
                                    extra_args: planner_extra_args,
                                    environment: planner_env,
                                    system_prompt: Some(&planner_system_prompt),
                                    images: images.as_deref(),
                                },
                                |text| {
                                    let Some(text) =
                                        review_transcript_line(&text, background_review)
                                    else {
                                        return;
                                    };
                                    let trimmed = text.trim();
                                    let is_plain_delta = trimmed.contains("\"assistantMessageEvent\"")
                                        && !trimmed.contains("\"timestamp\"")
                                        && !trimmed.contains("\"piNReceivedAt\"")
                                        && !trimmed.contains('\n');
                                    let parsed_event = if !is_plain_delta
                                        && !trimmed.is_empty()
                                        && !trimmed.starts_with("[stderr]")
                                        && trimmed.starts_with('{')
                                        && !trimmed.contains('\n')
                                    {
                                        serde_json::from_str::<serde_json::Value>(trimmed).ok()
                                    } else {
                                        None
                                    };
                                    if parsed_event.is_none() && trimmed.contains('\n') {
                                        for line in text.lines() {
                                            accumulate_planning_role_line(&mut turn_metrics, line);
                                        }
                                    }
                                    match planner_log.write_all(text.as_bytes()) {
                                        Ok(()) => {
                                            // Commit the user row before recording consumption;
                                            // a crash must not hide an accepted message.
                                            if let Some(event) = &parsed_event {
                                                observe_planner_steer_value(
                                                    &service,
                                                    &owner,
                                                    &planning_id,
                                                    event,
                                                );
                                            }
                                            notify_planning_output(&owner, &planning_id);
                                        }
                                        Err(error) => log_error = Some(error.to_string()),
                                    }
                                    if text.contains("\"tool") || text.contains("\"pi_n_process") {
                                        crate::file_changes::update_planning_from_log_chunk(
                                            &owner,
                                            &planning_id,
                                            &planning_worktree,
                                            &repo_str,
                                            &text,
                                        );
                                    }
                                    on_planner_line(&text);
                                    // Publish live Planner usage at assistant-message
                                    // and tool boundaries so the session token panel
                                    // does not wait for the committed turn summary.
                                    if let Some(event) = &parsed_event {
                                        accumulate_planning_role_value(&mut turn_metrics, event);
                                        let advanced =
                                            running.roles.get_mut("planner").is_some_and(|role| {
                                                accumulate_planning_role_value(role, event)
                                            });
                                        if advanced {
                                            if let Ok(mut runtime) = service.runtime.lock() {
                                                if runtime.state.run_id == owner {
                                                    let _ = runtime.emit(
                                                        EventKind::PlannerTurnProgress {
                                                            planning: running.clone(),
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                        if !has_planner_rpc
                                            && revision_run_id.is_some()
                                            && event["type"] == "tool_execution_start"
                                        {
                                            if let Some(tool_call_id) = event["toolCallId"].as_str() {
                                                let snapshot = match event["toolName"].as_str() {
                                                    Some("edit_graph") => Some(write_planner_revision_context(
                                                        &service, &owner, &graph_path, tool_call_id,
                                                    )),
                                                    Some("read_graph") => Some(write_planner_read_snapshot(
                                                        &service, &owner, &graph_path, tool_call_id,
                                                    )),
                                                    _ => None,
                                                };
                                                if let Some(snapshot) = snapshot {
                                                    match snapshot {
                                                        Ok(path) => planner_snapshot_files.push(path),
                                                        Err(error) => eprintln!("[Pi^n] [Planner] Cannot snapshot runtime state: {error}"),
                                                    }
                                                }
                                            }
                                        }
                                        if event["type"] == "tool_execution_end"
                                            && event["toolName"] == "switch_workspace"
                                            && event["isError"] != true
                                            && event["result"]["isError"] != true
                                        {
                                            let already_there = event["result"]["details"]
                                                .get("alreadyThere")
                                                .and_then(|value| value.as_bool())
                                                .unwrap_or(false);
                                            let requested_from_details = event["result"]["details"]
                                                .get("requestedId")
                                                .and_then(|value| value.as_str())
                                                .map(str::to_owned);
                                            let requested_from_content = event["result"]["content"]
                                                .as_array()
                                                .map(|parts| {
                                                    parts
                                                        .iter()
                                                        .filter_map(|part| part["text"].as_str())
                                                        .collect::<Vec<_>>()
                                                        .join("\n")
                                                })
                                                .and_then(|text| {
                                                    serde_json::from_str::<serde_json::Value>(&text)
                                                        .ok()
                                                })
                                                .and_then(|result| {
                                                    planner_workspace_requested_id(&result)
                                                        .map(str::to_owned)
                                                });
                                            if let Some(requested_node) =
                                                requested_from_details.or(requested_from_content)
                                            {
                                                if requested_node == "source" {
                                                    if !already_there {
                                                        planner_execution_id = None;
                                                        planner_workspace = repository.clone();
                                                        planning_worktree = planner_workspace
                                                            .to_string_lossy()
                                                            .into_owned();
                                                        running.worktree = Some(
                                                            crate::native::host_path(
                                                                &planner_workspace,
                                                            )
                                                            .to_string_lossy()
                                                            .into_owned(),
                                                        );
                                                        running.workspace_execution_id = None;
                                                        running.workspace_explicit = false;
                                                        let _ = fs::write(
                                                            directory.join("planner-workspace"),
                                                            planner_workspace
                                                                .to_string_lossy()
                                                                .as_bytes(),
                                                        );
                                                    }
                                                    if let Ok(mut runtime) = service.runtime.lock()
                                                    {
                                                        if runtime.state.run_id == owner {
                                                            if !already_there {
                                                                let _ = runtime.emit(EventKind::PlannerWorkspaceSelected { planning: running.clone() });
                                                            }
                                                            let allow_node_workspaces =
                                                                planner_followup_context_required(&runtime.state);
                                                            if let Ok(refreshed) =
                                                                planner_switchable_workspace_targets(
                                                                    &runtime,
                                                                    &planner_workspace,
                                                                    allow_node_workspaces,
                                                                    Some(&grants),
                                                                )
                                                            {
                                                                if let Ok(bytes) =
                                                                    serde_json::to_vec(&refreshed)
                                                                {
                                                                    let _ = crate::path_safety::write_file_no_follow(
                                                                        &planner_workspace_targets_file,
                                                                        &bytes,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                } else if let Some(resolution) =
                                                    service.runtime.lock().ok().and_then(
                                                        |runtime| {
                                                            runtime
                                                                .planner_workspace_for_node(
                                                                    &requested_node,
                                                                )
                                                                .ok()
                                                                .flatten()
                                                        },
                                                    )
                                                {
                                                    let target = resolution.execution;
                                                    if !already_there
                                                        || planner_execution_id.as_deref()
                                                            != Some(target.id.as_str())
                                                    {
                                                        planner_execution_id =
                                                            Some(target.id.clone());
                                                        planner_workspace =
                                                            PathBuf::from(&target.worktree);
                                                        planning_worktree = planner_workspace
                                                            .to_string_lossy()
                                                            .into_owned();
                                                        running.worktree = Some(
                                                            crate::native::host_path(
                                                                &planner_workspace,
                                                            )
                                                            .to_string_lossy()
                                                            .into_owned(),
                                                        );
                                                        running.workspace_execution_id =
                                                            Some(target.id.clone());
                                                        running.workspace_explicit = true;
                                                        let _ = fs::write(
                                                            directory.join("planner-workspace"),
                                                            planner_workspace
                                                                .to_string_lossy()
                                                                .as_bytes(),
                                                        );
                                                    }
                                                    if let Ok(mut runtime) = service.runtime.lock()
                                                    {
                                                        if runtime.state.run_id == owner {
                                                            if !already_there {
                                                                let _ = runtime.emit(EventKind::PlannerWorkspaceSelected { planning: running.clone() });
                                                            }
                                                            if let Some(requested_node) =
                                                                resolution.redirected_from
                                                            {
                                                                let actual_node =
                                                                    target.node.clone();
                                                                let _ = runtime.emit(EventKind::PlannerWorkspaceRedirected {
                                                                requested_node,
                                                                actual_node: actual_node.clone(),
                                                                reason: format!("the requested workspace was inherited and modified by {actual_node}; using the latest downstream workspace state"),
                                                            });
                                                            }
                                                            let allow_node_workspaces =
                                                                planner_followup_context_required(&runtime.state);
                                                            if let Ok(refreshed) =
                                                                planner_switchable_workspace_targets(
                                                                    &runtime,
                                                                    &planner_workspace,
                                                                    allow_node_workspaces,
                                                                    Some(&grants),
                                                                )
                                                            {
                                                                if let Ok(bytes) =
                                                                    serde_json::to_vec(&refreshed)
                                                                {
                                                                    let _ = crate::path_safety::write_file_no_follow(
                                                                        &planner_workspace_targets_file,
                                                                        &bytes,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        // When the Planner RPC is active and served edits, it already
                                        // persisted PlannerPreviewProgress synchronously; only fall back
                                        // to reading graph_path from disk when no RPC edit ran.
                                        if event["type"] == "tool_execution_end"
                                            && event["toolName"] == "edit_graph"
                                            && event["isError"] != true
                                            && event["result"]["isError"] != true
                                            && !planner_rpc_guard
                                                .as_ref()
                                                .is_some_and(|guard| guard.handled_edit())
                                        {
                                            project_planner_graph_preview(
                                                &service,
                                                &owner,
                                                &graph_path,
                                                background_review,
                                            );
                                        }
                                    }
                                },
                            );
                            drop(planner_rpc_guard);
                            for path in planner_snapshot_files {
                                let _ = fs::remove_file(path);
                            }
                            crate::file_changes::settle_planning(&owner, &planning_id);
                            if let Ok(root) = service_data_root(&service) {
                                let _ = crate::file_changes::persist_run(&root, &owner);
                            }
                            let planner_wall_sec = planner_start.elapsed().as_secs_f64();
                            if let Some(error) = log_error {
                                return Err(format!("Cannot persist planning output: {error}"));
                            }
                            finalize_planning_role_metrics(&mut turn_metrics);
                            let mut m = turn_metrics;
                            if m.duration_seconds == 0.0 {
                                m.duration_seconds = planner_wall_sec;
                            }
                            planner_metrics = Some(m);
                            planner_result.map_err(|error| {
                                check_planning_cancelled(&owner).err().unwrap_or(error)
                            })?;
                            if background_review {
                                notify_planning_output(&owner, &planning_id);
                            }
                            let candidate_graph: Graph = serde_json::from_str(
                                &fs::read_to_string(&graph_path)
                                    .map_err(|error| error.to_string())?,
                            )
                            .map_err(|error| error.to_string())?;
                            fs::copy(&graph_path, directory.join("graph.json"))
                                .map_err(|e| e.to_string())?;
                            candidate_graph
                        }
                        other => return Err(format!("Unsupported planning route: {other}")),
                    };
                    let total_planning_duration = planning_start.elapsed().as_secs_f64();
                    let model_duration = planner_metrics
                        .as_ref()
                        .map(|p| p.duration_seconds)
                        .unwrap_or(0.0);
                    let mut roles = std::collections::BTreeMap::new();
                    if let Some(m) = planner_metrics {
                        roles.insert("planner".to_string(), m);
                    }
                    if let Some(m) = roles.get("planner") {
                        eprintln!(
                    "[Pi^n] [Planner] Plan compiled: {} nodes, {} edges in {:.2}s (tokens: {}, tools: {}, errors: {})",
                    graph.nodes.len(),
                    graph.edges.len(),
                    m.duration_seconds,
                    m.usage.total_tokens,
                    m.tools,
                    m.tool_errors
                );
                    }

                    let summary = PlanningSummary {
                        planning_id: planning_id.clone(),
                        roles,
                        total_planning_duration,
                        model_duration,
                        status: Some("success".to_string()),
                        error: None,
                        created_at: Some(now_ms),
                        repository: Some(repo_str.clone()),
                        worktree: running.worktree.clone(),
                        workspace_execution_id: running.workspace_execution_id.clone(),
                        workspace_explicit: running.workspace_explicit,
                        plan_type: Some(route.plan_type.clone()),
                        goal: running.goal.clone(),
                        run_id: Some(owner.clone()),
                    };

                    if let Some(ref run_id) = revision_run_id {
                        let mut runtime =
                            service.runtime.lock().map_err(|error| error.to_string())?;
                        if runtime.state.run_id != *run_id {
                            return Err("Run changed during graph revision".into());
                        }
                        if runtime.state.approved {
                            // Reject an unauthorized addition before pausing any
                            // existing workers for the proposed graph revision.
                            runtime.validate_feedback_revision(&graph)?;
                            runtime.validate_published_nodes(&graph)?;
                            compiler::compile(&graph, true).map_err(|errors| {
                                serde_json::to_string(&errors).unwrap_or_default()
                            })?;
                            loop {
                                check_planning_cancelled(&owner)?;
                                let affected = runtime.revision_affected(&graph);
                                let busy = runtime.state.executions.iter().any(|execution| {
                                    execution.status == "running"
                                        && affected.contains(&execution.node)
                                }) || runtime.state.mergers.iter().any(|merger| {
                                    merger.status == "running"
                                        && merger
                                            .node
                                            .strip_prefix("merge:")
                                            .is_none_or(|node| affected.contains(node))
                                });
                                if !busy {
                                    break;
                                }
                                if !runtime.state.paused {
                                    runtime.pause(true)?;
                                    resume_after = true;
                                }
                                drop(runtime);
                                thread::sleep(std::time::Duration::from_millis(50));
                                runtime =
                                    service.runtime.lock().map_err(|error| error.to_string())?;
                                if runtime.state.run_id != *run_id {
                                    return Err("Run changed during graph revision".into());
                                }
                            }
                        }
                    }
                    // Auto Approve is a live toggle. A settings save made while this
                    // Planner turn was running must decide the plan it produces, not
                    // the value captured when the turn started.
                    let _source_guard = lock.lock().map_err(|e| e.to_string())?;
                    let mut runtime = service.runtime.lock().map_err(|error| error.to_string())?;
                    if let Some(auto_approve) = saved_auto_approve(&runtime) {
                        config.auto_approve = auto_approve;
                    }
                    check_planning_cancelled(&owner)?;
                    capture_planner_turn_workspaces(
                        &mut runtime,
                        &planning_id,
                        planner_execution_id.as_deref(),
                    )?;
                    if let Some(ref run_id) = revision_run_id {
                        if runtime.state.run_id != *run_id {
                            return Err("Run changed during graph revision".into());
                        }
                        if continuation_initial {
                            runtime.create_with_planning(
                                graph,
                                config.clone(),
                                Some(planning_id.clone()),
                                Some(summary.clone()),
                            )?;
                            runtime.set_route("graph")?;
                        } else if runtime.state.approved {
                            runtime.revise_graph(graph, summary.clone())?;
                        } else {
                            runtime.update_draft_graph(
                                graph,
                                planning_id.clone(),
                                summary.clone(),
                            )?;
                        }
                    } else {
                        runtime.create_with_planning(
                            graph,
                            config.clone(),
                            Some(planning_id.clone()),
                            Some(summary.clone()),
                        )?;
                        runtime.set_route_with_images(
                            &route.plan_type,
                            (route.plan_type == "serial")
                                .then(|| images.clone())
                                .flatten(),
                        )?;
                    }
                    if (route.plan_type == "serial" && revision_run_id.is_none())
                        || (route.plan_type == "graph"
                            && config.auto_approve
                            && !runtime.state.approved
                            && !runtime.state.graph.nodes.is_empty())
                    {
                        runtime.approve()?;
                    }
                    if background_review {
                        let pending = runtime
                            .state
                            .nodes
                            .values()
                            .any(|node| node.status != "completed");
                        runtime.emit(EventKind::PlannerReviewFinished {
                            planning: summary.clone(),
                            approval_required: pending && !config.auto_approve,
                        })?;
                    }
                    let env_prune_plan = if runtime.state.phase == "completed" {
                        runtime.plan_stale_environment_snapshot_prune()
                    } else {
                        None
                    };
                    let settled_repository = if runtime.state.phase == "completed"
                        && !runtime.is_serial()
                        && !service.driving.load(Ordering::SeqCst)
                    {
                        runtime.source_repository().ok().flatten()
                    } else {
                        None
                    };
                    let snapshot = runtime.state.clone();
                    drop(runtime);
                    drop(_source_guard);
                    if let Some((store, retained_env_refs, retained_launch_refs)) = env_prune_plan {
                        if let Err(error) = store.prune_unreferenced_snapshots(
                            &retained_env_refs,
                            &retained_launch_refs,
                        ) {
                            eprintln!("Cannot prune stale environment snapshots: {error}");
                        }
                    }
                    if let Some(repository) = settled_repository {
                        reclaim_source_snapshot(&service, &repository);
                    }
                    project_committed_planning_summary(&directory, &summary);
                    // The durable log is final now; tell every open conversation so a
                    // transcript read that raced the writer (or settled at a stale EOF)
                    // is re-read instead of staying cached until a page reload. This is
                    // not review-only: foreground turns need the same completion signal.
                    notify_planning_output(&owner, &planning_id);
                    // Defer `drive` until after `cancellation_guard.finish()`
                    // clears `service.planning`, so an already-running driver
                    // never wakes while `planning` is still true and misses it.
                    if snapshot.approved && (route.plan_type == "serial" || config.auto_approve) {
                        drive_after_commit = true;
                    }
                    Ok(snapshot)
                })();
                match plan_outcome {
                    Ok(snapshot) => Ok(snapshot),
                    Err(err) => {
                        crate::file_changes::record_planning_writer_end(&owner, &planning_id);
                        let mut roles: std::collections::BTreeMap<String, PlanningRoleMetrics> =
                            Default::default();
                        let mut model_duration = 0.0;
                        let planner_file = directory.join("planner.jsonl");
                        if planner_file.exists() {
                            if let Ok(content) = fs::read_to_string(&planner_file) {
                                let planner_model_cfg =
                                    PiModelConfig::resolve(PiRole::Planner, &config);
                                let planner_config = planner_model_cfg.effective_config(&config);
                                let m =
                                    parse_planning_role_metrics(&planner_config.model, &content);
                                model_duration += m.duration_seconds;
                                roles.insert("planner".into(), m);
                            }
                        }
                        if let Ok(content) = fs::read_to_string(directory.join("merger.jsonl")) {
                            if !content.is_empty() {
                                let model = PiModelConfig::resolve(PiRole::Merger, &config);
                                let metrics = parse_planning_role_metrics(&model.model, &content);
                                model_duration += metrics.duration_seconds;
                                roles.insert("merger".into(), metrics);
                            }
                        }
                        let failure_summary = PlanningSummary {
                            planning_id: planning_id.clone(),
                            roles,
                            total_planning_duration: planning_start.elapsed().as_secs_f64(),
                            model_duration,
                            status: Some("failed".to_string()),
                            error: Some(err.clone()),
                            created_at: Some(now_ms),
                            repository: Some(repo_str.clone()),
                            worktree: running.worktree.clone(),
                            workspace_execution_id: running.workspace_execution_id.clone(),
                            workspace_explicit: running.workspace_explicit,
                            plan_type: fs::read(directory.join("route.json"))
                                .ok()
                                .and_then(|bytes| serde_json::from_slice::<Route>(&bytes).ok())
                                .map(|route| route.plan_type)
                                .or_else(|| Some(resolved_mode.to_string())),
                            goal: running.goal.clone(),
                            run_id: Some(owner.clone()),
                        };
                        if let Err(error) = write_planning_summary(&directory, &failure_summary) {
                            eprintln!("Cannot persist planning failure: {error}");
                        }
                        if revision_run_id.is_none() || continuation_initial {
                            let persisted =
                                service.runtime.lock().map_err(|e| e.to_string()).and_then(
                                    |mut runtime| {
                                        if runtime.state.run_id == owner {
                                            runtime.emit(EventKind::PlanningFailed {
                                                planning: failure_summary.clone(),
                                            })
                                        } else {
                                            Ok(())
                                        }
                                    },
                                );
                            if let Err(error) = persisted {
                                eprintln!("Cannot persist failed planning Run: {error}");
                            }
                            notify_planning_output(&owner, &planning_id);
                        } else {
                            // Failed/cancelled revisions keep the old graph, but writes
                            // in the selected workspace still belong to subsequent jobs.
                            let captured = (|| -> Result<(), String> {
                                let _guard = lock.lock().map_err(|e| e.to_string())?;
                                let mut runtime =
                                    service.runtime.lock().map_err(|e| e.to_string())?;
                                if planner_workspace_selected
                                    && runtime.state.approved
                                    && revision_run_id.as_deref() == Some(&runtime.state.run_id)
                                {
                                    let capture = if let Some(id) = &planner_execution_id {
                                        capture_planner_turn_workspaces(
                                            &mut runtime,
                                            &planning_id,
                                            Some(id),
                                        )
                                    } else {
                                        runtime.capture_planner_source()
                                    };
                                    if let Err(error) = capture {
                                        if !runtime.state.paused {
                                            let _ = runtime.pause(true);
                                        }
                                        return Err(error);
                                    }
                                }
                                Ok(())
                            })();
                            if let Err(error) = captured {
                                resume_after = false; // Do not undo the safety pause below.
                                eprintln!(
                                    "Cannot snapshot Planner writes after failed revision: {error}"
                                );
                            }
                            if background_review {
                                let env_prune_plan = if let Ok(mut runtime) = service.runtime.lock() {
                                    if runtime.state.run_id == owner {
                                        let _ = runtime.emit(EventKind::PlannerReviewFinished {
                                            planning: failure_summary.clone(),
                                            approval_required: false,
                                        });
                                        if runtime.state.phase == "completed" {
                                            runtime.plan_stale_environment_snapshot_prune()
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some((store, retained_env_refs, retained_launch_refs)) =
                                    env_prune_plan
                                {
                                    if let Err(error) = store.prune_unreferenced_snapshots(
                                        &retained_env_refs,
                                        &retained_launch_refs,
                                    ) {
                                        eprintln!(
                                            "Cannot prune stale environment snapshots: {error}"
                                        );
                                    }
                                }
                            } else if let Ok(mut runtime) = service.runtime.lock() {
                                // The aborted turn's durable planner.jsonl stays part of
                                // this Run's conversation; record it without touching the
                                // compiled graph or the Run phase. Only the owning Run may
                                // receive it: a switched-away Run is recovered at startup.
                                if runtime.state.run_id == owner {
                                    let _ = runtime.emit(EventKind::PlannerTurnAborted {
                                        planning: failure_summary.clone(),
                                    });
                                }
                            }
                            // The failed turn's log is final too; re-read it instead of
                            // trusting a transcript window read while it was still writing.
                            notify_planning_output(&owner, &planning_id);
                        }
                        Err((err, Some(Box::new(failure_summary))))
                    }
                }
            })()
        },
    );
    let cancelled = check_planning_cancelled(&owner).is_err();
    let planner_only_stop = planner_conversation_stopped(&owner).unwrap_or(false);
    // A Planner conversation Stop aborts only the turn. Any internal
    // scheduling-only pause taken to drain a revision's affected writers must
    // be undone, and deferred jobs must resume; a run-wide Stop keeps both.
    let continue_scheduling = !cancelled || planner_only_stop;
    if resume_after && continue_scheduling {
        if let Ok(mut runtime) = service.runtime.lock() {
            if runtime.state.run_id == owner
                && !runtime.state.stop_requested
                && runtime.state.approved
                && runtime.state.paused
                && runtime.state.phase == "paused"
            {
                let _ = runtime.resume_scheduling();
            }
        }
    }
    let should_drive = drive_after_commit
        || (continue_scheduling
            && revision_run_id.is_some()
            && service
                .runtime
                .lock()
                .map(|runtime| {
                    runtime.state.run_id == owner
                        && !runtime.state.stop_requested
                        && runtime.state.phase == "running"
                        && !runtime.state.paused
                })
                .unwrap_or(false));
    cancellation_guard.finish();
    // A save during post-commit cleanup deferred to the still-active Planner.
    // Hand it back to the same guarded approval path once the turn releases its flag.
    let mut result = result;
    if let Ok(snapshot) = &mut result {
        if !cancelled && !snapshot.approved && snapshot.phase == "awaiting_approval" {
            if let (Some(config), Some(id)) = (&snapshot.config, snapshot.planning_id.as_deref()) {
                match approve_saved_draft(&service, &owner, std::path::Path::new(&config.repository), Some(id)) {
                    Ok(Some(approved)) => { *snapshot = approved; drive(service.clone()); }
                    Ok(None) => {}
                    Err(error) => eprintln!("Cannot auto-approve committed Planner draft: {error}"),
                }
            }
        }
    }
    if should_drive {
        drive(service.clone());
    }
    // A temporary pause is already undone; return that state rather than the
    // snapshot captured while the affected workers were being drained.
    result.map(|snapshot| {
        if resume_after {
            service
                .runtime
                .lock()
                .ok()
                .filter(|runtime| runtime.state.run_id == owner)
                .map(|runtime| runtime.state.clone())
                .unwrap_or(snapshot)
        } else {
            snapshot
        }
    })
}

// Selection events are the durable list of every borrowed slot, not just the
// final cwd. Capture after the entire Planner process tree has drained so a
// background Bash writer in a previous slot cannot escape the checkpoint.
pub(super) fn capture_planner_turn_workspaces(
    runtime: &mut Runtime,
    planning_id: &str,
    fallback: Option<&str>,
) -> Result<(), String> {
    let mut executions = Vec::new();
    for event in &runtime.state.events {
        if let EventKind::PlannerWorkspaceSelected { planning } = &event.kind {
            if planning.planning_id == planning_id {
                if let Some(id) = &planning.workspace_execution_id {
                    if !executions.contains(id) {
                        executions.push(id.clone());
                    }
                }
            }
        }
    }
    if let Some(id) = fallback {
        if !executions.iter().any(|existing| existing == id) {
            executions.push(id.to_string());
        }
    }
    for id in executions {
        capture_planner_workspace_when_idle(runtime, &id)?;
    }
    Ok(())
}

/// The Planner may share its workspace with a node/Merger that is still
/// running. Git-snapshotting that directory concurrently is unsafe, so leave
/// the capture to the writer's own completion path; it snapshots every byte
/// (including Planner writes) exactly once when the shared directory drains.
fn capture_planner_workspace_when_idle(
    runtime: &mut Runtime,
    execution_id: &str,
) -> Result<(), String> {
    let running = runtime
        .state
        .executions
        .iter()
        .find(|execution| execution.id == execution_id)
        .is_some_and(|execution| {
            runtime.path_is_running(std::path::Path::new(&execution.worktree))
        });
    if running {
        return Ok(());
    }
    runtime.capture_planner_workspace(execution_id)
}

pub(super) fn plan_goal(
    goal: String,
    config: Config,
    mode: Option<String>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    service: &Arc<Service>,
) -> Result<Snapshot, String> {
    plan_goal_internal(
        goal,
        config,
        mode.as_deref(),
        images,
        None,
        service,
        |_| {},
        |_| {},
    )
    .map_err(|(error, _)| error)
}

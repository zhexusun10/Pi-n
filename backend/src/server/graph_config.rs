//! Validate graph edits and persist conversation and default configuration.
use super::*;

pub(super) fn compile_graph(graph: Graph) -> Result<Plan, Vec<compiler::Diagnostic>> {
    compiler::compile(&graph, true)
}

fn requires_workspace_size_check(config: &Config, route_plan_type: Option<&str>) -> bool {
    route_plan_type == Some("graph") && config.isolate_parallel_nodes
}

pub(super) fn should_check_plan_goal_admission_size(
    revision_run_id: Option<&str>,
    continuation_initial: bool,
) -> bool {
    revision_run_id.is_none() || continuation_initial
}

pub(super) fn validate_run_admission_with_size_check(
    repository: &std::path::Path,
    config: &Config,
    mode: Option<&str>,
    check_size: impl FnOnce(&std::path::Path) -> Result<(), String>,
) -> Result<(), String> {
    if requires_workspace_size_check(config, mode) {
        crate::workspace::validate_admission_with_size_check(repository, check_size)
    } else {
        crate::workspace::validate_binding(repository)
    }
}

pub(super) fn save_graph(
    graph: Graph,
    config: Config,
    run_id: Option<String>,
    service: &Arc<Service>,
) -> ApiResult<Snapshot> {
    save_graph_with_size_check(
        graph,
        config,
        run_id,
        service,
        crate::workspace::cached_check_workspace_size,
    )
}

pub(super) fn save_graph_with_size_check(
    graph: Graph,
    config: Config,
    run_id: Option<String>,
    service: &Arc<Service>,
    check_size: impl FnOnce(&std::path::Path) -> Result<(), String>,
) -> ApiResult<Snapshot> {
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let enabling_isolation = if let Some(expected) = run_id.as_deref() {
        let runtime = service.runtime.lock()?;
        if runtime.state.run_id != expected {
            return Err(ApiError::conflict("Run changed while editing the graph"));
        }
        config.isolate_parallel_nodes
            && runtime
                .state
                .config
                .as_ref()
                .is_some_and(|previous| !previous.isolate_parallel_nodes)
    } else {
        false
    };
    if run_id.is_none() || enabling_isolation {
        validate_run_admission_with_size_check(
            std::path::Path::new(&config.repository),
            &config,
            Some("graph"),
            check_size,
        )?;
    }
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let mut runtime = service.runtime.lock()?;
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    if let Some(expected) = run_id {
        if runtime.state.run_id != expected {
            return Err(ApiError::conflict("Run changed while editing the graph"));
        }
        runtime.edit_draft_graph(graph, config)?;
    } else {
        runtime.create(graph, config)?;
        // A new manual Graph IR is a graph even if its only node is "task".
        runtime.set_route("graph")?;
    }
    Ok(runtime.state.clone())
}

pub(super) fn update_unstarted_node_task(
    run_id: String,
    node: String,
    old_task: String,
    task: String,
    service: &Arc<Service>,
) -> ApiResult<Snapshot> {
    let mut runtime = service.runtime.lock()?;
    if service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the Planner to finish before editing the node task"));
    }
    if runtime.state.run_id != run_id {
        return Err(ApiError::conflict("Run changed while editing the node task"));
    }
    runtime.update_unstarted_node_task(&node, &old_task, &task)?;
    Ok(runtime.state.clone())
}

pub(super) fn add_manual_node(
    run_id: String,
    request: crate::runtime::ManualNodeRequest,
    service: &Arc<Service>,
) -> ApiResult<Snapshot> {
    // Match the source-lock -> Run-lock ordering used by Planner revisions.
    // The source snapshot is captured atomically with the graph event.
    let repository = {
        let runtime = service.runtime.lock()?;
        if runtime.state.run_id != run_id {
            return Err(ApiError::conflict("Run changed while adding the node"));
        }
        runtime.source_repository()?.ok_or("Missing config")?
    };
    let lock = source_lock(&repository)?;
    let _source_guard = lock.lock()?;
    // Planner claims its flag before acquiring this mutex to read the graph.
    // Checking it under the mutex either rejects an active turn or commits
    // before a newly starting Planner can capture its revision base.
    let mut runtime = service.runtime.lock()?;
    if service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the Planner to finish before adding a node"));
    }
    if runtime.state.run_id != run_id || runtime.source_repository()?.as_ref() != Some(&repository)
    {
        return Err(ApiError::conflict("Run changed while adding the node"));
    }
    runtime.add_manual_node(request)?;
    let snapshot = runtime.state.clone();
    drop(runtime);
    if snapshot.approved && !snapshot.paused && snapshot.phase == "running" {
        drive(service.clone());
    }
    Ok(snapshot)
}

#[cfg(test)]
pub(super) fn save_config(config: Config, service: &Arc<Service>) -> ApiResult<Bootstrap> {
    save_config_projection(config, None, service, false)
}

/// The persisted global Auto Approve toggle, or `None` when no config has been
/// saved yet. A Planner turn consults it when it commits its plan, so toggling
/// Auto Approve while that turn runs still decides the plan it produces.
pub(super) fn saved_auto_approve(runtime: &Runtime) -> Option<bool> {
    fs::read(runtime.root.join("config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Config>(&bytes).ok())
        .map(|config| config.auto_approve)
}

/// A save inside a conversation owns only that Run's model selection. Keep the
/// last-saved global model defaults so other conversations and new ones do not
/// inherit this conversation's switch; all non-model settings stay global.
fn conversation_save_defaults(runtime: &Runtime, config: &Config) -> Config {
    let mut saved = config.clone();
    let global = fs::read(runtime.root.join("config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Config>(&bytes).ok())
        .or_else(|| runtime.state.config.clone());
    if let Some(global) = global {
        saved.model = global.model;
        saved.thinking_level = global.thinking_level;
        saved.role_models = global.role_models;
    }
    saved
}

pub(super) fn save_config_projection(
    mut config: Config,
    run_id: Option<String>,
    service: &Arc<Service>,
    metadata: bool,
) -> ApiResult<Bootstrap> {
    config.environment = None; // Native admission is Runtime-owned, never a UI default.
    config.validate_model_settings()?;
    config.max_feedback = normalize_max_feedback(config.max_feedback);
    config.max_parallel = normalize_max_parallel(config.max_parallel);
    let mut runtime = service.runtime.lock()?;
    if let Some(run_id) = &run_id {
        if runtime.state.run_id != *run_id {
            return Err(ApiError::conflict("Run changed while saving settings"));
        }
        // A Planner turn publishes its Run identity before it commits the Run's
        // configuration. The repository binding is validated at commit, so a
        // settings save may still proceed while that Run is planning.
        if let Some(current) = runtime.state.config.as_ref() {
            if !same_repository_binding(&current.repository, &config.repository) {
                return Err(ApiError::conflict("Settings repository does not match the selected Run"));
            }
        }
    }
    let defaults = run_id
        .as_ref()
        .map(|_| conversation_save_defaults(&runtime, &config))
        .unwrap_or_else(|| config.clone());
    runtime.save_default_config(&defaults).map_err(ApiError::internal)?;
    if run_id.is_some() {
        runtime.update_node_models(&config)?;
    }
    // A live turn will reconcile the saved toggle after releasing its slot.
    let draft = if run_id.is_some()
        && config.auto_approve
        && !service.planning.load(Ordering::SeqCst)
    {
        PendingDraft::capture(&runtime.state)
    } else {
        None
    };
    drop(runtime);
    // Settings are durable. Approval is best effort and the returned snapshot
    // still shows a waiting draft if its source capture fails.
    let approval = match draft {
        Some(draft) => draft.approve_if_enabled(service),
        None => Ok(None),
    };
    match approval {
        Ok(Some(_)) => drive(service.clone()),
        Ok(None) => {}
        Err(error) => eprintln!(
            "[Pi^n] Auto Approve saved but could not start Run {}: {error}",
            run_id.as_deref().unwrap_or_default()
        ),
    }
    #[cfg(not(feature = "fixture"))]
    {
        crate::engine::invalidate_warm_node();
        crate::provider_auth::warm();
        crate::engine::warm_planning_engines(config);
    }
    // Saving settings must not depend on a global sidebar read after commit.
    bootstrap_projection(service, metadata, false, false).map_err(ApiError::internal)
}

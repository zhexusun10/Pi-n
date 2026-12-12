//! Delete Runs and workspaces and resume deferred cleanup.
use super::*;

pub(super) fn reset_workspace(service: &Arc<Service>) -> ApiResult<Snapshot> {
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let mut runtime = service.runtime.lock()?;
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    #[cfg(not(feature = "fixture"))]
    crate::engine::invalidate_warm_node();
    let root = runtime.root.clone();
    let id = runtime.state.run_id.clone();
    let result = runtime.reset_workspace()?;
    crate::engine::stop_lingering_for_run(&id);
    crate::engine::stop_planner_services_for_run(&id);
    drop(runtime);
    invalidate_service_cache(&root, Some(&id));
    Ok(result)
}

pub(super) fn clear_history(service: &Arc<Service>) -> ApiResult<()> {
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let gate = construction_gate(service)?;
    let construction = gate.write().map_err(|e| e.to_string())?;
    let mut runtime = service.runtime.lock()?;
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let root = runtime.root.clone();
    // Collect child services while holding the primary runtime lock (preserving
    // the primary-runtime -> RUN_SERVICES lock order), drop RUN_SERVICES, then
    // hold all child runtime locks simultaneously across the active check and
    // DB clear to eliminate TOCTOU races.
    let mut children: Vec<Arc<Service>> = if let Some(registry) = RUN_SERVICES.get() {
        let registry = registry.lock()?;
        registry
            .get(&root)
            .into_iter()
            .flat_map(|runs| runs.values())
            .filter_map(Weak::upgrade)
            .filter(|child| !Arc::ptr_eq(child, service))
            .collect()
    } else {
        Vec::new()
    };
    children.sort_by_key(|child| Arc::as_ptr(child) as usize);
    children.dedup_by(|a, b| Arc::ptr_eq(a, b));
    let mut child_guards = Vec::with_capacity(children.len());
    for child in &children {
        if child.driving.load(Ordering::SeqCst) || child.planning.load(Ordering::SeqCst) {
            return Err(ApiError::conflict("Cannot clear history while another Run is active"));
        }
        let guard = child.runtime.lock()?;
        if guard.active() {
            return Err(ApiError::conflict("Cannot clear history while another Run is active"));
        }
        child_guards.push(guard);
    }
    let run_ids = runtime.store.runs().map_err(ApiError::internal)?;
    runtime.clear_history_deferred()?;
    for guard in &mut child_guards {
        guard.forget_deleted_runs(&run_ids)?;
    }
    drop(child_guards);
    drop(runtime);
    drop(construction);
    invalidate_service_cache(&root, None);
    #[cfg(not(feature = "fixture"))]
    crate::engine::invalidate_warm_node();
    for run_id in &run_ids {
        crate::engine::stop_lingering_for_run(run_id);
        crate::engine::stop_planner_services_for_run(run_id);
    }
    crate::cleanup::detached::wake_worker();
    Ok(())
}

pub(super) fn delete_run(run_id: String, service: &Arc<Service>) -> ApiResult<()> {
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let mut runtime = service.runtime.lock()?;
    if service.driving.load(Ordering::SeqCst) || service.planning.load(Ordering::SeqCst) {
        return Err(ApiError::conflict("Wait for the current operation to finish"));
    }
    let root = runtime.root.clone();
    runtime.delete_runs_deferred(std::slice::from_ref(&run_id))?;
    drop(runtime);
    invalidate_service_cache(&root, Some(&run_id));
    // Retire parked services only after deletion commits and Run locks are
    // released, before waking the cleanup worker, so process teardown cannot
    // block concurrent service lookups or fail a rejected request.
    #[cfg(not(feature = "fixture"))]
    crate::engine::invalidate_warm_node();
    crate::engine::stop_lingering_for_run(&run_id);
    crate::engine::stop_planner_services_for_run(&run_id);
    crate::cleanup::detached::wake_worker();
    Ok(())
}

/// Remove a binding's conversations, never the source project or shared engine
/// cache. Resolve ownership from the database, not the browser's run index.
pub(super) fn delete_workspace(repository: String, service: &Arc<Service>) -> ApiResult<Vec<String>> {
    if repository.trim().is_empty() || !std::path::Path::new(&repository).is_absolute() {
        return Err("An absolute workspace repository is required".into());
    }
    let (root, mut ids) = {
        let runtime = service.runtime.lock()?;
        let ids = runtime.store.runs_for_repository(&repository).map_err(ApiError::internal)?;
        (runtime.root.clone(), ids)
    };
    ids.sort();
    if ids.is_empty() {
        return Ok(ids);
    }
    let services = ids
        .iter()
        .map(|id| service_for_run(service, id, false))
        .collect::<Result<Vec<_>, _>>()?;
    // Keep every affected Run locked until the batch commits. Try-lock rather
    // than waiting while holding another Run; never hold the registry here.
    let mut runtimes = Vec::new();
    for (id, target) in ids.iter().zip(&services) {
        let runtime = target
            .runtime
            .try_lock()
            .map_err(|error| match error {
                std::sync::TryLockError::WouldBlock => ApiError::conflict("Workspace is busy; wait for its operations to finish"),
                std::sync::TryLockError::Poisoned(error) => error.into(),
            })?;
        if target.driving.load(Ordering::SeqCst)
            || target.planning.load(Ordering::SeqCst)
            || runtime.active()
            || runtime.state.phase == "planning"
        {
            return Err(ApiError::conflict("Cannot remove a workspace while one of its conversations is active"));
        }
        if runtime.state.run_id != *id
            || !runtime
                .state
                .config
                .as_ref()
                .is_some_and(|config| same_repository_binding(&config.repository, &repository))
        {
            return Err(ApiError::conflict("Workspace ownership changed; refresh before removing it"));
        }
        runtimes.push(runtime);
    }
    runtimes[0].delete_runs_deferred(&ids)?;
    for runtime in &mut runtimes {
        runtime.forget_deleted_runs(&ids)?;
    }
    drop(runtimes);
    for id in &ids {
        invalidate_service_cache(&root, Some(id));
    }
    #[cfg(not(feature = "fixture"))]
    crate::engine::invalidate_warm_node();
    for id in &ids {
        crate::engine::stop_lingering_for_run(id);
        crate::engine::stop_planner_services_for_run(id);
    }
    crate::cleanup::detached::wake_worker();
    Ok(ids)
}

pub(super) fn service_is_active_graph_or_planning(service: &Service) -> bool {
    if service.planning.load(Ordering::SeqCst) {
        return true;
    }
    let driving = service.driving.load(Ordering::SeqCst);
    match service.runtime.try_lock() {
        Ok(runtime) => !runtime.is_serial() && (driving || runtime.active()),
        // Conservative when lock is contended (e.g. approve()/add_manual_node()
        // transitioning a Run to active before driving=true): defer shadow GC.
        Err(_) => true,
    }
}

fn any_active_graph_or_planning_service(primary: &Arc<Service>) -> bool {
    if service_is_active_graph_or_planning(primary) {
        return true;
    }
    let Some(registry) = RUN_SERVICES.get() else {
        return false;
    };
    let Ok(registry) = registry.try_lock() else {
        // Conservative when registry lock is contended (e.g. a new Run is
        // being registered): defer background shadow GC to the next sweep.
        return true;
    };
    let services: Vec<Arc<Service>> = registry
        .values()
        .flat_map(|runs| runs.values())
        .filter_map(Weak::upgrade)
        .collect();
    drop(registry);
    services
        .into_iter()
        .any(|service| service_is_active_graph_or_planning(&service))
}

#[cfg(test)]
pub(super) fn retry_cleanup_tasks(service: &Arc<Service>) -> Result<(), String> {
    retry_cleanup_tasks_with_gc(service, true)
}

pub(super) fn retry_cleanup_tasks_with_gc(
    service: &Arc<Service>,
    run_periodic_orphan_gc: bool,
) -> Result<(), String> {
    let (root, tasks) = {
        let runtime = service.runtime.lock().map_err(|error| error.to_string())?;
        (runtime.root.clone(), runtime.store.pending_cleanups()?)
    };
    // Deleted Run IDs cannot be reused; detached receipts can only remove their
    // unique retired paths. Neither needs to hold a live Run's mutex during I/O.
    let store = crate::store::Store::open(&root.join("events.sqlite"))?;
    let mut cleaned_deleted = false;
    for task in tasks {
        if task.manifest.sequence.is_none() || store.run_was_deleted(&task.run_id)? {
            cleaned_deleted = true;
            if let Err(error) = crate::cleanup::attempt(&root, &store, &task) {
                eprintln!("[Pi^n] Pending cleanup {}: {error}", task.run_id);
            }
            continue;
        }
        let target = match service_for_run(service, &task.run_id, false) {
            Ok(target) => target,
            // Never substitute a different Run's mutex for ownership. A busy
            // or temporarily unavailable service retains its task for retry.
            Err(_) => continue,
        };
        if task.manifest.sequence.is_some()
            && (target.driving.load(Ordering::SeqCst) || target.planning.load(Ordering::SeqCst))
        {
            continue;
        }
        let runtime = target.runtime.lock().map_err(|error| error.to_string())?;
        // Deletion can commit between selecting the workspace task and locking
        // its Run. Release the lock and execute the replacement deletion task.
        if runtime.store.run_was_deleted(&task.run_id)? {
            drop(runtime);
            cleaned_deleted = true;
            if let Err(error) = crate::cleanup::attempt(&root, &store, &task) {
                eprintln!("[Pi^n] Pending cleanup {}: {error}", task.run_id);
            }
            continue;
        }
        if task.manifest.sequence.is_some()
            && (target.driving.load(Ordering::SeqCst) || target.planning.load(Ordering::SeqCst))
        {
            continue;
        }
        if let Err(error) = runtime.retry_cleanup_deferred(&task.run_id) {
            eprintln!("[Pi^n] Pending cleanup {}: {error}", task.run_id);
        }
    }
    if cleaned_deleted {
        store.reclaim_deleted_pages_passive();
    }
    if run_periodic_orphan_gc {
        if let Err(error) = crate::attachment_inputs::prune_orphaned_unscoped(
            &root,
            &store,
            std::time::Duration::from_secs(24 * 60 * 60),
        ) {
            eprintln!("[Pi^n] Orphaned attachment cleanup: {error}");
        }
        if let Err(error) = crate::cleanup::prune_orphaned_shadow_repos_with_guard(
            &root,
            &store,
            std::time::Duration::from_secs(10 * 60),
            || any_active_graph_or_planning_service(service),
        ) {
            eprintln!("[Pi^n] Orphaned shadow repository cleanup: {error}");
        }
        if let Err(error) = crate::cleanup::prune_retained_shadow_views_with_guard(
            &root,
            &store,
            || any_active_graph_or_planning_service(service),
        ) {
            eprintln!("[Pi^n] Retained shadow view cleanup: {error}");
        }
        if let Err(error) = crate::cleanup::prune_orphaned_publication_dirs(
            &root,
            &store,
            std::time::Duration::from_secs(60 * 60),
        ) {
            eprintln!("[Pi^n] Orphaned publication cache cleanup: {error}");
        }
    }
    crate::cleanup::detached::drain(&root, &store)
}

pub(super) fn enqueue_recovered_cleanup_tasks(service: &Arc<Service>) -> Result<(), String> {
    let runtime = service.runtime.lock().map_err(|error| error.to_string())?;
    runtime.store.backfill_cleanup_sources()?;
    for id in runtime.store.orphaned_cleanup_owners()? {
        let manifest = crate::cleanup::Manifest {
            targets: runtime.store.owned_cleanup_targets(&id)?,
            ..Default::default()
        };
        runtime
            .store
            .delete_run_with_cleanup(&id, Some(&manifest))?;
    }
    // Catch successful publications interrupted before cleanup was queued.
    // Queue the exact publication generation we found. The worker replays and
    // revalidates the Run before deletion; startup doesn't need its history.
    for (id, sequence) in runtime.store.completed_workspace_publications()? {
        if runtime.store.cleanup_task(&id)?.is_none() {
            runtime.store.enqueue_cleanup(
                &id,
                &crate::cleanup::Manifest {
                    targets: runtime.store.owned_cleanup_targets(&id)?,
                    sequence: Some(sequence),
                    ..Default::default()
                },
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn recover_cleanup_tasks(service: &Arc<Service>) -> Result<(), String> {
    enqueue_recovered_cleanup_tasks(service)?;
    retry_cleanup_tasks_with_gc(service, true)
}

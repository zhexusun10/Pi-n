//! Runtime workspaces operations.
use super::*;

impl Runtime {
    /// Keep Planner in the source project by default. Only an explicit
    /// `switch_workspace` selection from an earlier turn is retained across
    /// follow-ups while that workspace remains valid and unpublished; once
    /// graph execution completes, the caller stops selecting a node workspace
    /// and returns to source automatically.
    pub(crate) fn planner_workspace(&self) -> Result<Option<Execution>, String> {
        if self.shared_source_workspace() {
            return Ok(None);
        }
        let Some(execution) = self.planner_workspace_candidate()? else {
            return Ok(None);
        };
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        if !Self::same_workspace_path(Path::new(&execution.worktree), &repository)
            && self
                .planner_workspace_owner(&execution)
                .is_none_or(|owner| owner.id != execution.id)
        {
            eprintln!("[Pi^n] Retiring the selected Planner workspace for node '{}': its physical owner is a different execution. Planning in the source project instead", execution.node);
            return Ok(None);
        }
        if let Err(error) = self.validate_planner_workspace(&execution, &repository) {
            eprintln!("[Pi^n] Retiring the selected Planner workspace for node '{}': {error}. Planning in the source project instead", execution.node);
            return Ok(None);
        }
        Ok(Some(execution))
    }

    /// Continuation keeps the retained cwd, but a retry may have become its
    /// physical owner since the interrupted turn. Validate that owner just as
    /// for a new Planner turn; an active writer alone does not exclude Planner.
    pub(crate) fn planner_continuation_workspace(
        &self,
        workspace: &Path,
        execution_id: Option<&str>,
    ) -> Result<Option<Execution>, String> {
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        if Self::same_workspace_path(workspace, &repository) {
            return Ok(None);
        }
        let selected = self
            .state
            .executions
            .iter()
            .find(|execution| Some(execution.id.as_str()) == execution_id)
            .ok_or("The Planner workspace execution is missing")?;
        if !Self::same_workspace_path(workspace, Path::new(&selected.worktree)) {
            return Err(
                "The retained Planner workspace differs from its recorded execution".into(),
            );
        }
        let owner = self
            .planner_workspace_owner(selected)
            .ok_or("Planner workspace no longer has a recorded physical owner")?;
        let root = PathBuf::from(workspace::normalize_workspace_display_path(
            &self.run_workspace_root(),
        ));
        let actual = crate::path_safety::real_child_path(&root, workspace, false)?
            .ok_or("Planner workspace is no longer owned by this Run")?;
        if !workspace::has_private_git(&actual) {
            return Err("The retained Planner workspace is not a private Git repository".into());
        }
        self.recover_planner_workspace_readiness(owner, &repository)?;
        Ok(Some(owner.clone()))
    }

    fn validate_planner_workspace(
        &self,
        execution: &Execution,
        repository: &Path,
    ) -> Result<(), String> {
        let path = Path::new(&execution.worktree);
        if Self::same_workspace_path(path, repository) {
            return Ok(());
        }
        self.require_planner_workspace_prepared(execution)?;
        crate::workspace_view::validate_ready(path, repository)
    }

    fn require_planner_workspace_prepared(
        &self,
        execution: &Execution,
    ) -> Result<(), String> {
        // A reused slot can still have the previous occupant's ready marker
        // while its next execution is checking out. Only the current owner's
        // Prepared event proves that marker belongs to this attempt.
        if execution.status != "completed" && !self.state.events.iter().any(|event| matches!(
            &event.kind, EventKind::Prepared { execution_id, .. } if execution_id == &execution.id
        )) {
            return Err("workspace preparation has not completed for this execution".into());
        }
        Ok(())
    }

    fn recover_planner_workspace_readiness(
        &self,
        execution: &Execution,
        repository: &Path,
    ) -> Result<(), String> {
        match self.validate_planner_workspace(execution, repository) {
            Ok(()) => Ok(()),
            Err(error) => {
                // Only explicit continuation/capture may repair a stopped
                // snapshot. Optional slot discovery remains strictly read-only.
                self.require_planner_workspace_prepared(execution)?;
                let path = Path::new(&execution.worktree);
                if self.path_is_running(path) {
                    return Err(error);
                }
                workspace::recover_snapshot_readiness(
                    path,
                    repository,
                    execution.after.as_deref().unwrap_or(&execution.before),
                    &self.exclusions()?,
                )
                .map_err(|recovery| format!("{error}; snapshot recovery refused: {recovery}"))
            }
        }
    }

    fn planner_workspace_candidate(&self) -> Result<Option<Execution>, String> {
        let Some(current_id) = self
            .state
            .planning
            .as_ref()
            .filter(|planning| planning.workspace_explicit)
            .and_then(|planning| planning.workspace_execution_id.as_deref())
        else {
            return Ok(None);
        };
        let root = PathBuf::from(workspace::normalize_workspace_display_path(
            &self.run_workspace_root(),
        ));
        // Retained published slots can be older than subsequent source edits.
        // Only work recorded since publication can remain selected after publication.
        let unpublished: BTreeSet<_> = self
            .state
            .events
            .iter()
            .rev()
            .take_while(|event| !matches!(event.kind, EventKind::PublicationCompleted { .. }))
            .filter_map(|event| match &event.kind {
                EventKind::Started { execution, .. } => Some(execution.id.as_str()),
                EventKind::Prepared { execution_id, .. }
                | EventKind::Finished { execution_id, .. }
                | EventKind::PlannerWorkspaceSnapshotted { execution_id, .. } => {
                    Some(execution_id.as_str())
                }
                _ => None,
            })
            .chain(
                self.state
                    .executions
                    .iter()
                    .filter(|execution| self.batch_workspaces() && execution.status == "failed")
                    .map(|execution| execution.id.as_str()),
            )
            .collect();
        if self.state.published_head.is_some() && !unpublished.contains(current_id) {
            return Ok(None);
        }
        let Some(current) = self
            .state
            .executions
            .iter()
            .find(|execution| execution.id == current_id)
        else {
            return Ok(None);
        };
        if self.state.superseded_execution_ids.contains(&current.id)
            || !self.state.nodes.contains_key(&current.node)
        {
            return Ok(None);
        }
        let owner = self.planner_workspace_owner(current).unwrap_or(current);
        if self.state.superseded_execution_ids.contains(&owner.id)
            || !self.state.nodes.contains_key(&owner.node)
        {
            return Ok(None);
        }
        let path = Path::new(&owner.worktree);
        if !path.is_dir() {
            return Ok(None);
        }
        if self.state.config.as_ref().is_some_and(|config| {
            Path::new(&config.repository).is_dir()
                && crate::path_identity::same_path(path, Path::new(&config.repository))
        }) {
            return Ok(None);
        }
        let actual = match crate::path_safety::real_child_path(&root, path, false) {
            Ok(actual) => actual,
            Err(error) => {
                eprintln!(
                    "[Pi^n] The selected Planner workspace for node '{}' is unavailable: {error}",
                    owner.node
                );
                None
            }
        };
        if let Some(actual) = actual {
            if workspace::has_private_git(&actual) {
                let mut selected = owner.clone();
                selected.worktree = workspace::normalize_workspace_display_path(&actual);
                return Ok(Some(selected));
            }
        }
        Ok(None)
    }

    pub(super) fn same_workspace_path(left: &Path, right: &Path) -> bool {
        crate::path_identity::same_path(left, right)
    }

    pub(super) fn planner_workspace_owner(&self, target: &Execution) -> Option<&Execution> {
        // Superseding a node's conversation does not hand its physical slot
        // back to an older execution. Ownership changes only when a later
        // execution actually takes that slot, even if it too was superseded.
        self.state.executions.iter().rev().find(|execution| {
            Self::same_workspace_path(Path::new(&target.worktree), Path::new(&execution.worktree))
        })
    }

    pub(crate) fn planner_workspace_for_node(
        &self,
        node: &str,
    ) -> Result<Option<PlannerWorkspaceResolution>, String> {
        let Some(resolution) = self.planner_workspace_for_node_candidate(node)? else {
            return Ok(None);
        };
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        if self
            .validate_planner_workspace(&resolution.execution, &repository)
            .is_err()
        {
            return Ok(None);
        }
        Ok(Some(resolution))
    }

    fn planner_workspace_for_node_candidate(
        &self,
        node: &str,
    ) -> Result<Option<PlannerWorkspaceResolution>, String> {
        let root = PathBuf::from(workspace::normalize_workspace_display_path(
            &self.run_workspace_root(),
        ));
        let unpublished: BTreeSet<_> = self
            .state
            .events
            .iter()
            .rev()
            .take_while(|event| !matches!(event.kind, EventKind::PublicationCompleted { .. }))
            .filter_map(|event| match &event.kind {
                EventKind::Started { execution, .. } => Some(execution.id.as_str()),
                EventKind::Prepared { execution_id, .. }
                | EventKind::Finished { execution_id, .. }
                | EventKind::PlannerWorkspaceSnapshotted { execution_id, .. } => {
                    Some(execution_id.as_str())
                }
                _ => None,
            })
            .chain(
                self.state
                    .executions
                    .iter()
                    .filter(|execution| self.batch_workspaces() && execution.status == "failed")
                    .map(|execution| execution.id.as_str()),
            )
            .collect();
        for requested in self.state.executions.iter().rev() {
            if requested.node != node
                || self.state.superseded_execution_ids.contains(&requested.id)
                || (self.state.published_head.is_some()
                    && !unpublished.contains(requested.id.as_str()))
            {
                continue;
            }
            let owner = self.planner_workspace_owner(requested).unwrap_or(requested);
            if self.state.superseded_execution_ids.contains(&owner.id)
                || !self.state.nodes.contains_key(&owner.node)
                || !Path::new(&owner.worktree).is_dir()
            {
                return Ok(None);
            }
            let path = Path::new(&owner.worktree);
            let is_source = self.state.config.as_ref().is_some_and(|config| {
                path.is_dir()
                    && Path::new(&config.repository).is_dir()
                    && crate::path_identity::same_path(path, Path::new(&config.repository))
            });
            let selected = if is_source {
                owner.clone()
            } else {
                let Some(actual) = crate::path_safety::real_child_path(&root, path, false)? else {
                    return Ok(None);
                };
                if !workspace::has_private_git(&actual) {
                    return Ok(None);
                }
                let mut selected = owner.clone();
                selected.worktree = workspace::normalize_workspace_display_path(&actual);
                selected
            };
            return Ok(Some(PlannerWorkspaceResolution {
                redirected_from: (owner.node != node).then(|| node.to_string()),
                execution: selected,
            }));
        }
        Ok(None)
    }

    #[cfg(test)]
    pub(crate) fn planner_workspace_targets(
        &self,
        current_node: Option<&str>,
        current_workspace: &Path,
    ) -> Result<serde_json::Value, String> {
        let mut targets = serde_json::Map::new();
        if self.shared_source_workspace() {
            return Ok(serde_json::Value::Object(targets));
        }
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        let mut checked = std::collections::BTreeMap::<String, Result<(), String>>::new();
        for node in &self.state.graph.nodes {
            if current_node == Some(node.id.as_str()) {
                continue;
            }
            let resolution = match self.planner_workspace_for_node_candidate(&node.id) {
                Ok(Some(resolution)) => resolution,
                Ok(None) => continue,
                Err(error) => {
                    eprintln!(
                        "[Pi^n] Planner workspace for '{}' is unavailable: {error}",
                        node.id
                    );
                    continue;
                }
            };
            let path = Path::new(&resolution.execution.worktree);
            // The native launcher grants only slots of the same physical Run.
            // A source-direct execution cannot be a private switch target.
            if Self::same_workspace_path(path, &repository)
                || !path
                    .parent()
                    .zip(current_workspace.parent())
                    .is_some_and(|(target, current)| Self::same_workspace_path(target, current))
            {
                continue;
            }
            let id = resolution.execution.id.clone();
            if !checked.contains_key(&id) {
                let result = self.validate_planner_workspace(&resolution.execution, &repository);
                if let Err(error) = &result {
                    eprintln!(
                        "[Pi^n] Planner workspace for '{}' is unavailable: {error}",
                        resolution.execution.node
                    );
                }
                checked.insert(id.clone(), result);
            }
            if checked[&id].is_err() {
                continue;
            }
            let runtime_environment = if crate::workspace_view::is_bound(path) {
                Some(crate::native::workspace_environment(path)?)
            } else {
                None
            };
            targets.insert(
                node.id.clone(),
                serde_json::json!({
                    "requestedNode": node.id,
                    "actualNode": resolution.execution.node,
                    "executionId": resolution.execution.id,
                    "workspace": resolution.execution.worktree,
                    "runtimeEnvironment": runtime_environment,
                    "redirected": resolution.redirected_from.is_some(),
                }),
            );
        }
        Ok(serde_json::Value::Object(targets))
    }

    /// Build the authoritative workspace catalog for Planner's permanent
    /// `switch_workspace` tool, including `"source"` and explicit reasons for
    /// nodes that cannot currently be switched to.
    pub(crate) fn planner_workspace_catalog(
        &self,
        current_workspace: &Path,
        allow_node_workspaces: bool,
    ) -> Result<serde_json::Value, String> {
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        let source_path = workspace::normalize_workspace_display_path(&repository);
        let current_is_source = Self::same_workspace_path(current_workspace, &repository);
        let mut targets = serde_json::Map::new();
        targets.insert(
            "source".into(),
            serde_json::json!({
                "requestedNode": "source",
                "actualNode": "source",
                "executionId": "",
                "workspace": source_path,
                "isSource": true,
                "sourceEnvironment": crate::native::source_workspace_environment(),
            }),
        );
        let mut unavailable = serde_json::Map::new();
        let run_reason = if !self.state.approved || self.state.phase == "awaiting_approval" {
            Some("the graph has not been approved for execution yet; no node workspaces exist")
        } else if self.shared_source_workspace() {
            Some("this run executes directly in the source workspace rather than isolated node workspaces")
        } else if !allow_node_workspaces {
            if current_is_source {
                Some("graph execution has completed and the workspace automatically returned to the source workspace")
            } else {
                Some("graph execution has completed; pass \"source\" to switch back to the source workspace now, or the next turn will return automatically")
            }
        } else {
            None
        };
        if let Some(reason) = run_reason {
            return Ok(serde_json::json!({
                "__piNWorkspaceCatalog": 1,
                "targets": targets,
                "unavailable": unavailable,
                "runReason": reason,
            }));
        }

        let mut checked = std::collections::BTreeMap::<String, Result<(), String>>::new();
        for node in &self.state.graph.nodes {
            if node.id == "source" {
                continue;
            }
            let resolution = match self.planner_workspace_for_node_candidate(&node.id) {
                Ok(Some(resolution)) => resolution,
                Ok(None) => {
                    let has_active_execution = self.state.executions.iter().any(|execution| {
                        execution.node == node.id
                            && !self.state.superseded_execution_ids.contains(&execution.id)
                    });
                    let reason = if self.state.published_head.is_some()
                        && has_active_execution
                        && self
                            .state
                            .nodes
                            .get(&node.id)
                            .is_some_and(|state| state.status == "completed")
                    {
                        "its result has already been published to the source workspace; pass \"source\" to inspect it"
                    } else if has_active_execution {
                        "its workspace is no longer available on disk (it may still be preparing or was reclaimed)"
                    } else {
                        "it has not started executing yet and has no workspace"
                    };
                    unavailable.insert(node.id.clone(), serde_json::json!(reason));
                    continue;
                }
                Err(error) => {
                    eprintln!(
                        "[Pi^n] Planner workspace for '{}' is unavailable: {error}",
                        node.id
                    );
                    unavailable.insert(
                        node.id.clone(),
                        serde_json::json!("its workspace is currently unavailable"),
                    );
                    continue;
                }
            };
            let path = Path::new(&resolution.execution.worktree);
            if Self::same_workspace_path(path, &repository) {
                unavailable.insert(
                    node.id.clone(),
                    serde_json::json!(
                        "it executed directly in the source workspace; pass \"source\" to use the source workspace"
                    ),
                );
                continue;
            }
            if !current_is_source
                && !path
                    .parent()
                    .zip(current_workspace.parent())
                    .is_some_and(|(target, current)| Self::same_workspace_path(target, current))
            {
                unavailable.insert(
                    node.id.clone(),
                    serde_json::json!(
                        "its workspace belongs to another execution root and is not accessible from this turn"
                    ),
                );
                continue;
            }
            let id = resolution.execution.id.clone();
            if !checked.contains_key(&id) {
                let result = self.validate_planner_workspace(&resolution.execution, &repository);
                if let Err(error) = &result {
                    eprintln!(
                        "[Pi^n] Planner workspace for '{}' is unavailable: {error}",
                        resolution.execution.node
                    );
                }
                checked.insert(id.clone(), result);
            }
            if checked[&id].is_err() {
                let reason = if self
                    .require_planner_workspace_prepared(&resolution.execution)
                    .is_err()
                {
                    "its workspace is still preparing (or failed before preparation) and is not ready yet"
                } else {
                    "its workspace failed readiness validation and is currently unavailable"
                };
                unavailable.insert(node.id.clone(), serde_json::json!(reason));
                continue;
            }
            let runtime_environment = if crate::workspace_view::is_bound(path) {
                Some(crate::native::workspace_environment(path)?)
            } else {
                None
            };
            targets.insert(
                node.id.clone(),
                serde_json::json!({
                    "requestedNode": node.id,
                    "actualNode": resolution.execution.node,
                    "executionId": resolution.execution.id,
                    "workspace": resolution.execution.worktree,
                    "runtimeEnvironment": runtime_environment,
                    "redirected": resolution.redirected_from.is_some(),
                }),
            );
        }
        Ok(serde_json::json!({
            "__piNWorkspaceCatalog": 1,
            "targets": targets,
            "unavailable": unavailable,
        }))
    }

    pub(crate) fn capture_planner_workspace(&mut self, execution_id: &str) -> Result<(), String> {
        let selected = self
            .state
            .executions
            .iter()
            .find(|e| e.id == execution_id)
            .cloned()
            .ok_or("Planner workspace execution is missing")?;
        let execution = self
            .planner_workspace_owner(&selected)
            .cloned()
            .ok_or("Planner workspace no longer has a recorded physical owner")?;
        if execution.id != selected.id {
            return Err("Planner workspace ownership changed after selection; refusing to capture another execution".into());
        }
        let path = Path::new(&execution.worktree);
        if self.path_is_running(path) {
            return Err("Planner workspace still has an active writer".into());
        }
        let root = PathBuf::from(workspace::normalize_workspace_display_path(
            &self.run_workspace_root(),
        ));
        crate::path_safety::real_child_path(&root, path, false)?
            .ok_or("Planner workspace is no longer owned by this Run")?;
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        self.recover_planner_workspace_readiness(&execution, &repository)
            .map_err(|error| format!("Cannot capture an unready Planner workspace: {error}"))?;
        let expected = execution.after.as_deref().unwrap_or(&execution.before);
        workspace::verify_prepared_ancestor(path, expected)?;
        let detached = self.state.superseded_execution_ids.contains(&execution.id)
            || !self.state.nodes.contains_key(&execution.node);
        let exclusions = self.exclusions()?;
        let head = if detached {
            workspace::snapshot_detached_planner_scoped(
                path,
                &repository,
                &self.state.run_id,
                &execution.id,
                &exclusions,
            )?
        } else {
            workspace::snapshot_node_scoped(
                path,
                &repository,
                &execution.node,
                Some(&self.state.run_id),
                &exclusions,
            )?
        };
        let mut result = None;
        let mut environment_changed = false;
        if let (Some(store), Some(previous)) = (
            self.environments()?,
            execution.result.as_ref().or(execution.input.as_ref()),
        ) {
            if store.load_launch(&previous.launch_ref)?.state_bound() {
                // Planner is a separate writer, not another attempt/session of
                // this node. Advance E/L together with code in one replay event.
                let input = crate::environment::CompositeResult {
                    generation: Uuid::new_v4().to_string(),
                    ..previous.clone()
                };
                let sealed = store.seal(path, &input, &head, vec![])?;
                environment_changed = sealed.environment_ref != previous.environment_ref
                    || sealed.launch_ref != previous.launch_ref;
                result = Some(sealed);
            }
        }
        if head != expected || environment_changed {
            let invalidated = if detached {
                Vec::new()
            } else {
                downstream(&self.state.graph, &execution.node)
                    .into_iter()
                    .filter(|name| {
                        name != &execution.node && !execution.workspace_lineage.contains(name)
                    })
                    .collect()
            };
            self.emit(EventKind::PlannerWorkspaceSnapshotted {
                execution_id: execution.id,
                head,
                result,
                invalidated,
                detached,
            })?;
        }
        Ok(())
    }

    pub(crate) fn capture_planner_source(&mut self) -> Result<(), String> {
        self.require_current_file_contract()?;
        if self.is_serial() || self.batch_workspaces() {
            return Ok(());
        }
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        // Plain directories are not materialized until the first node dispatch;
        // a Planner turn before that has no Git snapshot to record.
        if !workspace::is_standard_git(&repository)
            && workspace::shadow_repo_if_exists(&repository)?.is_none()
        {
            return Ok(());
        }
        let head = snapshot_repository_scoped_with_retry(&repository, &self.exclusions()?)?;
        if head != self.latest_source_head() {
            self.emit(EventKind::SourceSnapshotted { head })?;
        }
        Ok(())
    }
}

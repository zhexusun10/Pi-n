//! Runtime workspaces operations.
use super::*;

impl Runtime {
    /// The latest usable workspace is the preferred cwd. A latest slot whose
    /// preparation has not completed (or that fails the readiness/binding gate)
    /// is retired for this selection instead of failing the turn: the Planner
    /// still has to answer the user, so it falls back to the source project
    /// rather than blocking the conversation or silently using an older slot.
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
            eprintln!("[Pi^n] Retiring the latest Planner workspace for node '{}': its physical owner is a different execution. Planning in the source project instead", execution.node);
            return Ok(None);
        }
        if let Err(error) = self.validate_planner_workspace(&execution, &repository) {
            eprintln!("[Pi^n] Retiring the latest Planner workspace for node '{}': {error}. Planning in the source project instead", execution.node);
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
        let root = PathBuf::from(workspace::normalize_workspace_display_path(
            &self.run_workspace_root(),
        ));
        // Retained published slots can be older than subsequent source edits.
        // Only work recorded since publication can supersede the source cwd.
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

        // A Planner may explicitly ask to move to another existing node
        // workspace. Keep that choice for another follow-up when no newer node
        // execution has produced a workspace. This is important because the
        // Planner's current cwd is conversation state too: reselecting the
        // globally newest execution on every message would undo the explicit
        // move even when the graph has not changed.
        if let Some(current_id) = self
            .state
            .planning
            .as_ref()
            .and_then(|planning| planning.workspace_execution_id.as_deref())
        {
            let current_index = self
                .state
                .executions
                .iter()
                .position(|execution| execution.id == current_id);
            let selection_sequence = self.state.events.iter().rev().find_map(|event| {
                matches!(&event.kind, EventKind::PlannerWorkspaceSelected { planning }
                    if planning.workspace_execution_id.as_deref() == Some(current_id))
                .then_some(event.sequence)
            });
            let newer_workspace = if let Some(sequence) = selection_sequence {
                self.state
                    .events
                    .iter()
                    .filter(|event| event.sequence > sequence)
                    .any(|event| {
                        let execution_id = match &event.kind {
                            EventKind::Started { execution, .. } => Some(execution.id.as_str()),
                            EventKind::Prepared { execution_id, .. }
                            | EventKind::Finished { execution_id, .. }
                            | EventKind::PlannerWorkspaceSnapshotted { execution_id, .. }
                            | EventKind::WorkspaceResolved { execution_id, .. } => {
                                Some(execution_id.as_str())
                            }
                            EventKind::Failed {
                                execution_id: Some(execution_id),
                                ..
                            } => Some(execution_id.as_str()),
                            _ => None,
                        };
                        execution_id.is_some_and(|execution_id| execution_id != current_id)
                    })
            } else {
                current_index.is_some_and(|index| {
                    self.state
                        .executions
                        .iter()
                        .skip(index + 1)
                        .any(|execution| {
                            !self.state.superseded_execution_ids.contains(&execution.id)
                                && self.state.nodes.contains_key(&execution.node)
                        })
                })
            };
            let current_is_new =
                self.state.published_head.is_none() || unpublished.contains(current_id);
            if current_index.is_some() && !newer_workspace && current_is_new {
                if let Some(current) = self
                    .state
                    .executions
                    .iter()
                    .find(|execution| execution.id == current_id)
                {
                    let path = Path::new(&current.worktree);
                    if self.path_is_running(path) {
                        return Ok(Some(current.clone()));
                    }
                    if path.is_dir() {
                        if self.state.config.as_ref().is_some_and(|config| {
                            Path::new(&config.repository).is_dir()
                                && crate::path_identity::same_path(
                                    path,
                                    Path::new(&config.repository),
                                )
                        }) {
                            return Ok(Some(current.clone()));
                        }
                        let actual = match crate::path_safety::real_child_path(&root, path, false) {
                            Ok(actual) => actual,
                            Err(error) => {
                                eprintln!("[Pi^n] The explicit Planner workspace for node '{}' is unavailable: {error}", current.node);
                                None
                            }
                        };
                        if let Some(actual) = actual {
                            if workspace::has_private_git(&actual) {
                                let mut selected = current.clone();
                                selected.worktree =
                                    workspace::normalize_workspace_display_path(&actual);
                                return Ok(Some(selected));
                            }
                        }
                    }
                }
            }
        }

        let mut seen = BTreeSet::new();
        let mut reserved = false;
        for execution in self.state.executions.iter().rev() {
            if self.state.superseded_execution_ids.contains(&execution.id)
                || !self.state.nodes.contains_key(&execution.node)
                || (self.state.published_head.is_some()
                    && !unpublished.contains(execution.id.as_str()))
                || !seen.insert(execution.worktree.clone())
            {
                continue;
            }
            let path = Path::new(&execution.worktree);
            // Even an active frontier is the latest workspace. Planner starts
            // directly in it; the writer snapshots the shared directory later.
            if self.path_is_running(path) {
                return Ok(Some(execution.clone()));
            }
            // Published-node follow-ups can use source directly, outside the
            // private Run root. Once their writer drains, Planner uses source too.
            if self.state.published_head.is_some()
                && self.state.config.as_ref().is_some_and(|config| {
                    path.is_dir()
                        && Path::new(&config.repository).is_dir()
                        && crate::path_identity::same_path(path, Path::new(&config.repository))
                })
            {
                return Ok(None);
            }
            // Do not retreat to an ancestor just because its current child is
            // reserved. Another parallel frontier is valid; a stale ancestor isn't.
            let descendants = downstream(&self.state.graph, &execution.node);
            if descendants.iter().any(|name| {
                name != &execution.node
                    && self.state.nodes.get(name).is_some_and(|node| {
                        matches!(node.status.as_str(), "completed" | "failed" | "running")
                    })
                    && self.state.executions.iter().any(|child| {
                        child.node == *name
                            && Path::new(&child.worktree).is_dir()
                            && !self.state.superseded_execution_ids.contains(&child.id)
                    })
            }) {
                continue;
            }
            if !path.is_dir() {
                // An unusable latest slot never becomes an older-slot fallback;
                // Planner answers from the source project for this selection.
                eprintln!(
                    "[Pi^n] Retiring the latest Planner workspace for node '{}': {}",
                    execution.node,
                    path.display()
                );
                return Ok(None);
            }
            // Only a recorded, real child of this Run may become a Planner cwd.
            // A slot that fails that gate is retired like an unready one: the
            // Planner keeps answering from the source project.
            let actual = match crate::path_safety::real_child_path(&root, path, false) {
                Ok(Some(actual)) => actual,
                Ok(None) => {
                    eprintln!("[Pi^n] Retiring the latest Planner workspace for node '{}': {} is outside this Run. Planning in the source project instead", execution.node, path.display());
                    return Ok(None);
                }
                Err(error) => {
                    eprintln!("[Pi^n] Retiring the latest Planner workspace for node '{}': {error}. Planning in the source project instead", execution.node);
                    return Ok(None);
                }
            };
            if self.workspace_reserved(path, None) {
                reserved = true;
                continue;
            }
            if !workspace::has_private_git(&actual) {
                eprintln!("[Pi^n] Retiring the latest Planner workspace for node '{}': {} is not a private Git repository. Planning in the source project instead", execution.node, actual.display());
                return Ok(None);
            }
            let mut selected = execution.clone();
            selected.worktree = workspace::normalize_workspace_display_path(&actual);
            return Ok(Some(selected));
        }
        if reserved {
            return Err(
                "Current workspaces are reserved for feedback; continue the repair before planning"
                    .into(),
            );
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

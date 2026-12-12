//! Workspace ownership and recovery of interrupted legacy Planner writes.
use super::*;

impl Runtime {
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

    fn recover_planner_workspace_readiness(
        &self,
        execution: &Execution,
        repository: &Path,
    ) -> Result<(), String> {
        // A reused slot can still have the previous occupant's ready marker.
        // Only the current owner's Prepared event proves it was checked out.
        if execution.status != "completed" && !self.state.events.iter().any(|event| matches!(
            &event.kind, EventKind::Prepared { execution_id, .. } if execution_id == &execution.id
        )) {
            return Err("workspace preparation has not completed for this execution".into());
        }
        let path = Path::new(&execution.worktree);
        if let Err(error) = crate::workspace_view::validate_ready(path, repository) {
            workspace::recover_snapshot_readiness(
                path,
                repository,
                execution.after.as_deref().unwrap_or(&execution.before),
                &self.exclusions()?,
            )
            .map_err(|recovery| format!("{error}; snapshot recovery refused: {recovery}"))?;
        }
        Ok(())
    }

    /// Old Planner versions could edit private slots. Preserve those writes
    /// on crash recovery without making the slot available to a new turn.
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

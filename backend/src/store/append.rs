//! Commit logs and business events before changing projections or cache cursors.
use super::*;

struct PendingChange {
    event: Event,
    output_bytes: usize,
}

impl Store {
    pub(super) fn append_events(
        &self,
        state: &mut Snapshot,
        kinds: Vec<EventKind>,
    ) -> Result<bool, String> {
        if kinds
            .iter()
            .all(|kind| matches!(kind, EventKind::Output { .. }))
        {
            return self.append_logs(state, kinds);
        }
        // Inline imports could replace already committed logs. All output must
        // pass through the append-only output channel, including mixed batches.
        for kind in &kinds {
            kind.validate_current_format()?;
            match kind {
                EventKind::Finished { output, .. } if !output.is_empty() => {
                    return Err(
                        "Inline execution transcripts are unsupported; append output first".into(),
                    );
                }
                EventKind::Started { execution, .. } | EventKind::MergerStarted { execution }
                    if !execution.output.is_empty() =>
                {
                    return Err("Executions must start without inline output".into());
                }
                _ => {}
            }
        }
        let count = kinds.len();
        let mut changes = Vec::with_capacity(count);
        let mut offsets = HashMap::new();
        {
            let _guard = store_write_guard()?;
            self.ensure_not_deleted(&state.run_id)?;
            let tx = self
                .connection
                .unchecked_transaction()
                .map_err(|e| e.to_string())?;
            for kind in kinds {
                let timestamp = now();
                if let EventKind::Output { execution_id, text } = &kind {
                    let offset = match offsets
                        .get(execution_id)
                        .copied()
                        .or_else(|| self.execution_offsets.borrow().get(execution_id).copied())
                    {
                        Some(offset) => offset,
                        None => self.log_bytes(&state.run_id, execution_id)?,
                    };
                    logs::append_chunks(&tx, &state.run_id, execution_id, offset, text)?;
                    offsets.insert(execution_id.clone(), offset + text.len());
                    changes.push(PendingChange {
                        output_bytes: offset + text.len(),
                        event: Event {
                            sequence: 0,
                            timestamp,
                            kind,
                        },
                    });
                    continue;
                }
                let payload = serde_json::to_string(&kind).map_err(|e| e.to_string())?;
                let (direct, nested) = created_planning_ids(&kind);
                tx.execute(
                    "INSERT INTO events(run_id,timestamp,payload,planning_id,nested_planning_id,kind,execution_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![state.run_id, timestamp, payload, direct, nested, event_kind_name(&kind), event_execution_id(&kind)],
                ).map_err(|e| e.to_string())?;
                changes.push(PendingChange {
                    event: Event {
                        sequence: tx.last_insert_rowid(),
                        timestamp,
                        kind,
                    },
                    output_bytes: 0,
                });
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        // No projection or cache mutation precedes the durable commit, and
        // derived projection/file-change/metrics work never holds STORE_WRITE_LOCK.
        self.execution_offsets.borrow_mut().extend(offsets);
        let mut terminal = false;
        let mut metrics_changed = false;
        let mut has_business_event = false;
        for PendingChange {
            event,
            output_bytes,
        } in changes
        {
            if let EventKind::Output { execution_id, text } = &event.kind {
                if logs::apply_output(state, execution_id, text, output_bytes) {
                    metrics_changed = true;
                }
                continue;
            }
            has_business_event = true;
            crate::model::apply_without_metrics(state, &event);
            let repository = state.config.as_ref().map_or("", |config| config.repository.as_str());
            let data_root = self.connection.path().and_then(|path| Path::new(path).parent());
            crate::server::ambient_hooks::internal::input_committed(data_root, &state.run_id, &event.kind);
            match &event.kind {
                EventKind::PlanningStarted {
                    config, planning, ..
                } => {
                    let root = planning
                        .worktree
                        .as_deref()
                        .filter(|path| !path.is_empty())
                        .or_else(|| planning.repository.as_deref().filter(|path| !path.is_empty()))
                        .unwrap_or(config.repository.as_str());
                    crate::file_changes::record_planning_writer_start(
                        &state.run_id,
                        &planning.planning_id,
                        root,
                        data_root,
                    );
                }
                EventKind::PlannerReviewStarted { planning }
                | EventKind::PlannerWorkspaceSelected { planning } => {
                    let root = planning
                        .worktree
                        .as_deref()
                        .filter(|path| !path.is_empty())
                        .or_else(|| planning.repository.as_deref().filter(|path| !path.is_empty()))
                        .unwrap_or(repository);
                    crate::file_changes::record_planning_writer_start(
                        &state.run_id,
                        &planning.planning_id,
                        root,
                        data_root,
                    );
                }
                EventKind::PlanningFailed { planning }
                | EventKind::PlannerTurnAborted { planning }
                | EventKind::PlannerReviewFinished { planning, .. } => {
                    crate::file_changes::record_planning_writer_end(
                        &state.run_id,
                        &planning.planning_id,
                    );
                }
                EventKind::Created { .. } | EventKind::GraphRevised { .. } => {
                    crate::file_changes::clear_planning_writers(&state.run_id);
                }
                EventKind::PublicationStarted {
                    repository: target, ..
                } => {
                    let root = if target.is_empty() {
                        repository
                    } else {
                        target.as_str()
                    };
                    crate::file_changes::record_publication_writer_start(
                        &state.run_id,
                        root,
                        data_root,
                    );
                }
                EventKind::PublicationCompleted { .. } | EventKind::PublicationFailed { .. } => {
                    crate::file_changes::record_publication_writer_end(&state.run_id);
                }
                EventKind::MergerStarted { execution } => {
                    crate::file_changes::record_execution_writer_start(
                        &state.run_id,
                        execution,
                        repository,
                        data_root,
                    );
                }
                EventKind::Started { execution, .. } => {
                    let exclusive = crate::file_changes::record_execution_writer_start(
                        &state.run_id,
                        execution,
                        repository,
                        data_root,
                    );
                    crate::file_changes::record_execution_start(&state.run_id, execution, repository);
                    // Shared Graph workers and concurrent runs on the same physical
                    // workspace have per-tool evidence. A workspace-wide comparison
                    // would assign concurrent edits to every overlapping execution.
                    if exclusive
                        && (state.isolated_workspaces != Some(false)
                            || state.plan_type.as_deref() == Some("serial"))
                    {
                        crate::file_changes::record_direct_snapshot_start(
                            &state.run_id,
                            execution,
                            repository,
                            data_root,
                        );
                    }
                }
                _ => {}
            }
            if matches!(
                event.kind,
                EventKind::Finished { .. }
                    | EventKind::Failed { .. }
                    | EventKind::MergerFinished { .. }
                    | EventKind::MergerFailed { .. }
            ) {
                terminal = true;
                if let Some(id) = event_execution_id(&event.kind) {
                    if let Some(exec) = state.executions.iter().chain(&state.mergers).find(|e| e.id == id) {
                        crate::file_changes::settle_execution(&state.run_id, exec, repository);
                    } else {
                        crate::file_changes::record_execution_writer_end(&state.run_id, id);
                    }
                    self.forget_log_cursor(id);
                }
            }
        }
        if has_business_event || metrics_changed {
            state.run_metrics = Some(state.compute_run_metrics());
        }
        if terminal {
            self.appended_since_checkpoint.set(0);
            self.save_checkpoint(state, has_business_event);
        } else {
            self.note_appended(state, count, has_business_event);
        }
        Ok(metrics_changed)
    }
}

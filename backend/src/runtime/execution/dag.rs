//! Dependency-driven dispatch for graphs with explicit workspace choices.
//! A scheduling pass reserves worker slots, never a layer or a delivery group.
//! Sealed results remain usable by private consumers until a source reader
//! actually needs them. Publication is a separate, source-exclusive writer.
use super::*;

#[derive(Default)]
struct SourceEpoch {
    // Shared results completed after the last snapshot are not in its tree.
    changed: BTreeSet<String>,
    revised: bool,
}

impl SourceEpoch {
    fn since_snapshot(state: &Snapshot) -> Self {
        let mut finished = BTreeSet::new();
        let mut revised = false;
        for event in state.events.iter().rev() {
            match &event.kind {
                EventKind::SourceSnapshotted { .. } | EventKind::PublicationCompleted { .. } => {
                    break
                }
                EventKind::Finished {
                    execution_id, head, ..
                } if head.is_empty() => {
                    finished.insert(execution_id);
                }
                EventKind::GraphRevised { .. } | EventKind::ManualGraphRevised { .. } => {
                    revised = true;
                }
                _ => {}
            }
        }
        let changed = state
            .executions
            .iter()
            .filter(|execution| finished.contains(&execution.id))
            .map(|execution| execution.node.clone())
            .collect();
        Self { changed, revised }
    }
}

impl Runtime {
    /// Select only the commits needed by ready source consumers. Include their
    /// ancestors in the receipt so later consumers don't re-publish old inputs.
    /// Feedback invalidates the sender before repair: its sealed result is an
    /// additional input even though there is no forward edge to the target.
    fn demanded_heads(
        &self,
        decision: &scheduler::Decision,
        private: &BTreeSet<String>,
        repository: &Path,
    ) -> Vec<String> {
        let mut needed = BTreeSet::new();
        let mut senders = BTreeSet::new();
        // An input outside the ranked slot window must not make an unrelated
        // consumer wait for its merge (or its conflict resolution).
        for node in decision.ready.iter().take(decision.slots) {
            if private.contains(&node.id) {
                continue;
            }
            // Only a ready shared repair needs the sender written back.
            // A private repair composes those same inputs at admission.
            for (id, head) in &self.state.nodes[&node.id].feedback_inputs {
                if !head.is_empty() && !self.state.published_heads.contains(head) {
                    senders.insert(id);
                }
            }
            if let Some(parents) = decision.parents.get(&node.id) {
                for parent in parents {
                    if self.state.nodes[parent].head.as_ref().is_some_and(|head| {
                        !head.is_empty() && !self.state.published_heads.contains(head)
                    }) {
                        needed.insert(parent.as_str());
                    }
                }
            }
        }
        if !senders.is_empty() {
            for execution in &self.state.executions {
                if senders.contains(&execution.id)
                    && !self.state.superseded_execution_ids.contains(&execution.id)
                {
                    needed.insert(execution.node.as_str());
                }
            }
        }
        let mut heads = if needed.is_empty() {
            BTreeSet::new()
        } else {
            let scope = DependencyIndex::parents(&self.state.graph).reachable(needed);
            self.state
                .undelivered_private_heads(Some(&scope), Some(repository))
        };
        self.include_pending_result(&mut heads);
        heads.into_iter().collect()
    }

    /// Seal exactly this publication's inputs. Other private nodes can finish
    /// while the worker runs; they must never be added to this receipt.
    fn start_dag_publication(
        &mut self,
        repository: &Path,
        heads: &[String],
        mode: DispatchMode,
    ) -> Result<bool, String> {
        if heads.is_empty() || mode == DispatchMode::DeferPublication || self.state.stop_requested {
            return Ok(false);
        }
        if mode == DispatchMode::CurrentPrivateBatch
            && self.state.preview_graph.as_ref().is_some_and(|draft| {
                let affected = self.revision_affected(draft);
                self.removes_delivery_inputs(draft, heads)
                    || self.state.executions.iter().any(|e| {
                        affected.contains(&e.node)
                            && e.after.as_ref().is_some_and(|h| heads.contains(h))
                    })
            })
        {
            return Ok(false);
        }
        if self.publication_blocker(repository, heads).is_some() {
            return Ok(false);
        }
        self.emit_outputs(vec![
            EventKind::BatchHandoffRequested {
                recovery_execution_ids: vec![],
            },
            EventKind::PublicationStarted {
                repository: repository.to_string_lossy().into_owned(),
                heads: heads.to_vec(),
            },
        ])?;
        Ok(true)
    }

    /// At quiescence deliver successful terminal branches even if a different
    /// branch is blocked. Do not expose intermediate work on a failed path.
    fn finish_dag_pass(&mut self, repository: &Path, mode: DispatchMode) -> Result<(), String> {
        if self.active()
            || self.state.executions.iter().any(|e| e.status == "running")
            || self.state.paused
            || self.state.stop_requested
            || !self.state.pending_feedback.is_empty()
            || mode == DispatchMode::DeferPublication
        {
            return Ok(());
        }
        let complete = self
            .state
            .nodes
            .values()
            .all(|node| node.status == "completed");
        let mut heads = if complete {
            self.state.undelivered_private_heads(None, Some(repository))
        } else {
            // A follow-up may leave old downstream states marked completed
            // until its verdict is known. Never deliver those provisional files
            // if the upstream turn was paused, failed or is waiting for repair.
            let unavailable = DependencyIndex::children(&self.state.graph).reachable(
                self.state
                    .nodes
                    .iter()
                    .filter(|(_, node)| node.status != "completed")
                    .map(|(id, _)| id.as_str()),
            );
            let terminals = self
                .state
                .plan
                .iter()
                .flat_map(|plan| &plan.terminals)
                .filter(|id| !unavailable.contains(*id))
                .map(String::as_str);
            let scope = DependencyIndex::parents(&self.state.graph).reachable(terminals);
            self.state
                .undelivered_private_heads_matching(Some(repository), |execution| {
                    scope.contains(&execution.node) || self.state.is_standalone(execution)
                })
        };
        self.include_pending_result(&mut heads);
        if !heads.is_empty() {
            self.start_dag_publication(repository, &heads.into_iter().collect::<Vec<_>>(), mode)?;
        } else if mode == DispatchMode::Normal && self.state.phase != "needs_attention" {
            self.emit(EventKind::Settled)?;
        }
        Ok(())
    }

    /// Remove only nodes whose input is not yet safe to use. Once a source
    /// boundary is needed, avoid refilling the source indefinitely ahead of it.
    fn filter_dag_inputs(
        &self,
        decision: &mut scheduler::Decision,
        private: &BTreeSet<String>,
        repository: &Path,
        publishing: bool,
        demands: &[String],
    ) -> BTreeSet<String> {
        let standalone = self
            .state
            .mergers
            .iter()
            .any(|e| e.node == "merger" && e.status == "running");
        let source_busy = publishing || standalone || self.path_is_running(repository);
        let epoch = if private.is_empty() {
            SourceEpoch::default()
        } else {
            SourceEpoch::since_snapshot(&self.state)
        };
        let missing_base = self.latest_source_head().is_empty();
        let mut refresh = BTreeSet::new();
        for id in private {
            if self.retained_private_continuation(id).is_some() {
                continue;
            }
            // Only a shared sender needs a live source boundary. Private
            // verdicts and rechecks have sealed inputs just like forward edges.
            let node = &self.state.nodes[id];
            let live_turn = node.human_instruction
                && node.feedback_continuation.is_none()
                && (node.feedback_inputs.is_empty()
                    || node.feedback_inputs.values().any(String::is_empty));
            if missing_base
                || epoch.revised
                || decision
                    .parents
                    .get(id)
                    .is_some_and(|parents| parents.iter().any(|p| epoch.changed.contains(p)))
                || live_turn
                || node.edit_execution_id.is_some()
            {
                refresh.insert(id.clone());
            }
        }

        // Drain writers for a snapshot only when its consumer has a slot.
        // A lower-ranked private sibling cannot delay a shared critical path.
        let drain_for_capture = source_busy
            && decision
                .ready
                .iter()
                .take(decision.slots)
                .any(|node| refresh.contains(&node.id));
        let allow_source = !publishing && !standalone && demands.is_empty() && !drain_for_capture;
        let protected = self
            .state
            .publication
            .as_ref()
            .filter(|_| publishing)
            .map_or(demands, |publication| publication.heads.as_slice());
        let missing_inputs = |id: &str| {
            decision
                .parents
                .get(id)
                .into_iter()
                .flatten()
                .filter_map(|parent| self.state.nodes[parent].head.as_ref())
                .chain(self.state.nodes[id].feedback_inputs.values())
                .filter(|head| !head.is_empty() && !self.state.published_heads.contains(head))
        };
        // The driver refills immediately after launching a write-back. Keep
        // slots for ranked readers this receipt will unblock, while allowing
        // private work to use the remaining capacity.
        if publishing {
            let reserved = decision
                .ready
                .iter()
                .take(decision.slots)
                .filter(|node| {
                    if private.contains(&node.id) {
                        return false;
                    }
                    let mut missing = missing_inputs(&node.id).peekable();
                    missing.peek().is_some() && missing.all(|head| protected.contains(head))
                })
                .count();
            decision.slots -= reserved;
        }
        decision.ready.retain(|node| {
            if !private.contains(&node.id) {
                // Disk backfill can look beyond the ranked window. Never
                // promote a shared job that still needs its own publication.
                return allow_source && missing_inputs(&node.id).next().is_none();
            }
            if source_busy && refresh.contains(&node.id) {
                return false;
            }
            if !publishing && protected.is_empty() {
                return true;
            }
            // A pending publication may integrate a conflict resolution.
            // Consumers of those inputs must wait for that exact result.
            let state = &self.state.nodes[&node.id];
            if missing_inputs(&node.id)
                .chain(state.head.iter())
                .any(|head| protected.contains(head))
            {
                return false;
            }
            // A fresh repair or recheck receives sealed files, not a failed
            // writer's directory. Retried turns still need the ownership gate.
            let sealed_feedback = !refresh.contains(&node.id)
                && (!state.feedback_inputs.is_empty() || state.feedback_continuation.is_some());
            if state.continuation
                || state.edit_execution_id.is_some()
                || (state.human_instruction && !sealed_feedback)
                || self.retained_private_continuation(&node.id).is_some()
            {
                return if publishing {
                    self.private_continuation_during_publication(&node.id)
                } else {
                    self.private_continuation_clear_of(&node.id, protected)
                };
            }
            true
        });
        refresh
    }

    pub(super) fn dispatch_dag(
        &mut self,
        mode: DispatchMode,
        pending_sources: &[&str],
        jobs: &mut Vec<Job>,
        mut baselines: Option<&mut crate::file_changes::DeferredBaselines>,
        mut preflight: Option<&mut BatchPreflight>,
    ) -> Result<(), String> {
        loop {
            let decision = self.scheduling_decision(pending_sources)?;
            let mut inline = BatchPreflight::inline();
            let slot = preflight.as_deref_mut().unwrap_or(&mut inline);
            let Some(batch) = self.prepare_dag_batch(decision, mode, slot)? else {
                return Ok(());
            };
            let config = self.state.effective_config().ok_or("Missing config")?;
            let repository = batch.resolved_repository.clone();
            let blocked =
                self.bind_dispatch_batch(batch, &config, jobs, baselines.as_deref_mut())?;
            if !jobs.is_empty() || self.state.paused {
                return Ok(());
            }
            if !blocked {
                return self.finish_dag_pass(&repository, mode);
            }
            // Admission just blocked at least one ready node. Propagate that
            // failure and rerank before deciding the graph is quiescent: a
            // consumer outside the previous slot window may need publication.
        }
    }

    fn prepare_dag_batch(
        &mut self,
        mut decision: scheduler::Decision,
        mode: DispatchMode,
        slot: &mut BatchPreflight,
    ) -> Result<Option<DispatchBatch>, String> {
        let publishing = matches!(self.state.phase.as_str(), "publishing" | "merging");
        if self.state.stop_requested || (self.active() && decision.ready.is_empty()) {
            return Ok(None);
        }
        let repository = match resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        ) {
            Err(_) if self.active() => return Ok(None),
            value => value?,
        };
        let private: BTreeSet<_> = decision
            .ready
            .iter()
            .filter(|node| {
                let turn = &self.state.nodes[&node.id];
                // An unannotated node may already own an undelivered result.
                // Continue from that private head, not from empty shared source.
                let owns_input = node.isolated_workspace.is_none()
                    && turn.human_instruction
                    && turn.head.as_ref().is_some_and(|head| {
                        !head.is_empty() && !self.state.published_heads.contains(head)
                    });
                node.isolated_workspace == Some(true)
                    || owns_input
                    || self.retained_private_continuation(&node.id).is_some()
            })
            .map(|node| node.id.clone())
            .collect();
        // Rank before selecting publication inputs. Resource filtering below
        // preserves this order, including for lower-ranked backfill candidates.
        scheduler::prioritize(&self.state, &mut decision.ready, decision.slots);
        let demands = self.demanded_heads(&decision, &private, &repository);
        if !publishing && self.start_dag_publication(&repository, &demands, mode)? {
            return Ok(None);
        }
        if mode == DispatchMode::CurrentPrivateBatch {
            // A live Planner can observe safe deliveries, not start new work.
            self.finish_dag_pass(&repository, mode)?;
            return Ok(None);
        }
        if decision.slots == 0 {
            return Ok(None);
        }
        let refresh =
            self.filter_dag_inputs(&mut decision, &private, &repository, publishing, &demands);
        if decision.slots == 0 {
            return Ok(None);
        }
        if decision.ready.is_empty() {
            self.finish_dag_pass(&repository, mode)?;
            return Ok(None);
        }
        let alternatives = decision
            .ready
            .split_off(decision.slots.min(decision.ready.len()));
        let mut ready = decision.ready;
        let mut has_private = ready.iter().any(|node| private.contains(&node.id));
        let mut capture = ready.iter().any(|node| refresh.contains(&node.id));
        let alternatives: Vec<_> = alternatives
            .into_iter()
            .filter(|node| {
                // Shared alternatives already passed the input gate and need
                // no private preparation, even after a revision or retry.
                if !private.contains(&node.id) {
                    return true;
                }
                let state = &self.state.nodes[&node.id];
                state.status == "waiting"
                    && !state.human_instruction
                    && !state.continuation
                    && state.feedback_continuation.is_none()
                    && state.edit_execution_id.is_none()
                    && (capture || !refresh.contains(&node.id))
            })
            .collect();
        let mut events = Vec::new();
        if has_private {
            if !self.private_recovery_available(&ready)? {
                return Ok(None);
            }
            let prepared = self.private_environment_events(
                &repository,
                mode,
                capture,
                &ready,
                &alternatives,
                Some(&private),
                slot,
            );
            match prepared {
                Ok(preflight::Availability::Ready(prepared_events)) => {
                    events = prepared_events;
                    if slot.budget.as_ref().is_some_and(|budget| budget.limited) {
                        if alternatives.is_empty() {
                            scheduler::prioritize(&self.state, &mut ready, 1);
                        } else {
                            ready.extend(alternatives);
                        }
                    }
                }
                Ok(preflight::Availability::SharedOnly) => {
                    // Only already eligible source jobs may bypass checkout.
                    // Private nodes stay waiting with their original binding.
                    ready.extend(alternatives);
                    ready.retain(|node| !private.contains(&node.id));
                    ready.truncate(decision.slots);
                    has_private = false;
                    capture = false;
                }
                Ok(preflight::Availability::Pending) => return Ok(None),
                Err(_) if self.active() => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        // Bind rechecks only after disk admission chooses the actual candidates.
        let feedback = match self.prepare_feedback_continuations(&ready) {
            Err(_) if self.active() => return Ok(None),
            result => result?,
        };
        if !publishing {
            events.push(EventKind::ExecutionBatchStarted {
                nodes: ready.iter().map(|n| n.id.clone()).collect(),
                isolated: has_private
                    || self
                        .state
                        .executions
                        .iter()
                        .any(|e| e.status == "running" && !self.state.execution_in_source(e)),
                resumed: !capture,
            });
        }
        if let Some(head) = slot.pinned_source.take() {
            self.remember_source(&self.state.run_id, &repository)?;
            events.push(EventKind::SourceSnapshotted { head });
        }
        self.emit_outputs(events)?;
        slot.confirm_baseline(&self.state);
        Ok(Some(DispatchBatch {
            ready,
            slots: decision.slots,
            dependencies: decision.parents,
            undelivered_feedback_turns: feedback,
            resolved_repository: repository,
            target: DispatchTarget::Private,
            planned_private: Some(private),
            budget: slot.budget.take(),
        }))
    }
}

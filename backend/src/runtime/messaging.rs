//! Runtime messaging operations.
use super::*;

impl Runtime {
    /// Prove source ownership from the message claim or a prior recovery event,
    /// not merely from a workspace path that happens to alias the source.
    pub(super) fn execution_was_source_direct(&self, execution: &Execution) -> bool {
        let Some((index, sequences)) =
            self.state
                .events
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, event)| match &event.kind {
                    EventKind::Started {
                        execution: started,
                        message_sequences,
                        ..
                    } if started.id == execution.id => Some((index, message_sequences.as_ref())),
                    _ => None,
                })
        else {
            return false;
        };
        if sequences.is_some_and(|sequences| self.state.events[..index].iter().any(|event| {
            sequences.contains(&event.sequence) && matches!(&event.kind,
                EventKind::Invalidated { target, source_direct: true, .. } if target == &execution.node)
        })) {
            return true;
        }
        for event in self.state.events[..index].iter().rev() {
            match &event.kind {
                EventKind::ConversationEdited {
                    target,
                    source_direct: true,
                    ..
                } if target == &execution.node => return true,
                EventKind::RecoveryQueued {
                    nodes,
                    continuation_nodes,
                    source_direct_nodes,
                    ..
                } if nodes.contains(&execution.node) => {
                    if source_direct_nodes.contains(&execution.node) {
                        return true;
                    }
                    // In batch Runs a standalone follow-up may have used a
                    // private cwd. Retrying it must retain its no-review intent,
                    // independently of the next batch's directory choice.
                    return self.batch_workspaces()
                        && continuation_nodes.contains(&execution.node)
                        && self.state.events[..index]
                            .iter()
                            .rev()
                            .find_map(|event| match &event.kind {
                                EventKind::Started {
                                    execution: previous,
                                    ..
                                } if previous.node == execution.node => Some(previous),
                                _ => None,
                            })
                            .is_some_and(|previous| self.execution_was_source_direct(previous));
                }
                EventKind::Started {
                    execution: previous,
                    ..
                } if previous.node == execution.node => return false,
                _ => {}
            }
        }
        false
    }

    fn queue_node_recovery(&mut self, scope: RecoveryScope) -> Result<(), String> {
        let mut roots = if scope == RecoveryScope::InterruptedOnly {
            self.state.interrupted_nodes()
        } else {
            self.state.failed_retry_nodes()
        };
        if scope == RecoveryScope::AllFailed {
            roots.extend(self.state.preparation_failed_nodes());
        }
        self.queue_recovery_roots(roots, scope == RecoveryScope::AllFailed, false)
    }

    fn queue_recovery_roots(
        &mut self,
        mut roots: Vec<String>,
        resume_failed: bool,
        targeted: bool,
    ) -> Result<(), String> {
        roots.sort();
        roots.dedup();
        if roots.is_empty() {
            return Ok(());
        }
        // Older Runs may already have failed after a settings save made while
        // the writer was active. Retarget the roots before changing their state.
        self.sync_failed_node_models(Some(&roots))?;
        let continuation_nodes = roots.clone();
        // A post-publication follow-up may have failed in the source directory.
        // Record that ownership so replay does not turn its retry into a Graph
        // workspace or publish the source-direct turn a second time.
        let source_direct_nodes = if self.batch_workspaces() {
            let config = self.state.config.as_ref().ok_or("Missing config")?;
            let repository = resolve_repository(&self.root, config)?;
            roots
                .iter()
                .filter(|name| {
                    self.state
                        .executions
                        .iter()
                        .rev()
                        .find(|execution| {
                            execution.node == **name
                                && !self.state.superseded_execution_ids.contains(&execution.id)
                        })
                        .is_some_and(|execution| {
                            execution.status == "failed"
                                && Self::same_workspace_path(
                                    Path::new(&execution.worktree),
                                    &repository,
                                )
                                && self.execution_was_source_direct(execution)
                        })
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        let mut recovery = crate::compiler::DependencyIndex::children(&self.state.graph)
            .reachable(roots.iter().map(String::as_str));
        // Do not disturb a completed branch. Retry the selected failed attempts
        // and unblock the failed/blocked work that depends on them.
        recovery.retain(|name| {
            self.state.nodes.get(name).is_some_and(|node| {
                matches!(node.status.as_str(), "failed" | "blocked")
                    && (!targeted
                        || continuation_nodes.contains(name)
                        || (node.status == "blocked"
                            && !self.state.node_has_own_blocked_failure(name)))
            })
        });
        if recovery.is_empty() {
            return Ok(());
        }
        self.emit(EventKind::RecoveryQueued {
            nodes: recovery.into_iter().collect(),
            continuation_nodes,
            resume_failed,
            source_direct_nodes,
        })
    }

    /// Continue one failed node without retrying other failed branches or
    /// creating a user message. Global pause remains a run-wide barrier; only
    /// a single-node Run can be unpaused without scheduling unrelated work.
    pub fn resume_node(&mut self, node: &str) -> Result<(), String> {
        if !self.state.can_resume_node(node) {
            return Err("This node cannot be continued while it is running, blocked by another node, or the Run is paused".into());
        }
        resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        self.queue_recovery_roots(vec![node.to_string()], true, true)?;
        if self.state.paused {
            self.emit(EventKind::Paused { paused: false })?;
        }
        Ok(())
    }

    /// Record intent before terminating processes, including workers not yet spawned.
    /// Scheduling-only pauses (e.g. Planner revision drain) do not call this.
    pub fn request_execution_stop(
        &mut self,
        node: Option<&str>,
    ) -> Result<Vec<(String, String)>, String> {
        let executions: Vec<_> = self
            .state
            .executions
            .iter()
            .filter(|execution| {
                execution.status == "running" && node.is_none_or(|node| execution.node == node)
            })
            .map(|execution| (execution.node.clone(), execution.id.clone()))
            .collect();
        if !executions.is_empty() {
            self.emit(EventKind::ExecutionStopRequested {
                execution_ids: executions.iter().map(|(_, id)| id.clone()).collect(),
            })?;
        }
        Ok(executions)
    }

    pub fn pause(&mut self, paused: bool) -> Result<(), String> {
        // Resuming interrupted or queued work must not silently retry an
        // unrelated failure. Once that work settles, Continue remains
        // available for an explicit retry of the failed nodes.
        let paused_work = !self.state.interrupted_nodes().is_empty()
            || (self.state.paused
                && self
                    .state
                    .nodes
                    .values()
                    .any(|node| matches!(node.status.as_str(), "waiting" | "dirty")));
        let scope = if paused_work {
            RecoveryScope::InterruptedOnly
        } else {
            RecoveryScope::AllFailed
        };
        self.set_paused(paused, Some(scope))
    }

    /// Undo an internal scheduling-only pause without retrying failed work.
    pub fn resume_scheduling(&mut self) -> Result<(), String> {
        self.set_paused(false, None)
    }

    /// A message to one node may unpause the Run, but is not an explicit
    /// request to retry any unrelated failure.
    pub fn resume_after_intervention(&mut self) -> Result<(), String> {
        self.set_paused(false, Some(RecoveryScope::InterruptedOnly))
    }

    fn set_paused(
        &mut self,
        paused: bool,
        recovery: Option<RecoveryScope>,
    ) -> Result<(), String> {
        if matches!(
            self.state.phase.as_str(),
            "publishing" | "merging" | "publication_failed"
        ) {
            return Err("Publication has its own lifecycle; wait for it to finish or retry failed publication".into());
        }
        if self.state.phase == "launching_result"
            || self
                .state
                .result_execution
                .as_ref()
                .is_some_and(|execution| execution.status == "running")
        {
            return Err("Wait for the published result execution to finish".into());
        }
        if !self.state.approved {
            return Err("Approve the graph first".into());
        }
        if !paused {
            if self.state.executions.iter().any(|execution| {
                execution.status == "running"
                    && self.state.execution_stop_requests.contains(&execution.id)
            }) {
                return Err("Wait for paused executions to stop before continuing".into());
            }
            resolve_repository(
                &self.root,
                self.state.config.as_ref().ok_or("Missing config")?,
            )?;
            if let Some(scope) = recovery {
                self.queue_node_recovery(scope)?;
            }
        }
        self.emit(EventKind::Paused { paused })
    }

    /// Record a turn addressed to a completed node without changing its result
    /// or scheduling another execution. The finished Pi process cannot be steered.
    pub fn message_completed_node(
        &mut self,
        node: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
    ) -> Result<(), String> {
        if !self.state.approved
            || self.state.nodes.get(node).map(|n| n.status.as_str()) != Some("completed")
        {
            return Err("Select a completed node to message".into());
        }
        if !has_message_content(instruction, images.as_deref()) {
            return Err("Enter a message for the node".into());
        }
        self.emit(EventKind::NodeMessaged {
            node: node.into(),
            instruction: instruction.trim().into(),
            images,
            queued: false,
            literal_slash: false,
            request_id: None,
        })
    }

    /// Waiting/invalidated nodes already have scheduled work. Add input without
    /// turning it into a continuation of stale files or waking a paused Run.
    pub(crate) fn queue_waiting_node_message(
        &mut self,
        node: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
        request_id: Option<String>,
        literal_slash: bool,
    ) -> Result<bool, String> {
        let state = self.state.nodes.get(node).ok_or("Select a node")?;
        if !matches!(state.status.as_str(), "waiting" | "dirty" | "blocked") {
            return Ok(false);
        }
        if !self.state.approved {
            return Err("Approve the graph before updating a node".into());
        }
        if !has_message_content(instruction, images.as_deref()) {
            return Err("Enter an instruction for the node".into());
        }
        self.emit(EventKind::NodeMessaged {
            node: node.into(),
            instruction: instruction.trim().into(),
            images,
            queued: true,
            literal_slash,
            request_id,
        })?;
        Ok(true)
    }

    pub fn intervene(&mut self, node: &str, instruction: &str) -> Result<(), String> {
        self.intervene_with_images(node, instruction, None)
    }

    pub fn intervene_with_images(
        &mut self,
        node: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
    ) -> Result<(), String> {
        self.intervene_with_request_id(node, instruction, images, None, false)
    }

    pub(crate) fn intervene_with_request_id(
        &mut self,
        node: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
        request_id: Option<String>,
        literal_slash: bool,
    ) -> Result<(), String> {
        if !has_message_content(instruction, images.as_deref()) {
            return Err("Enter an instruction for the node".into());
        }
        if self.queue_waiting_node_message(node, instruction, images.clone(), request_id.clone(), literal_slash)? {
            return Ok(());
        }
        if !self.state.executions.iter().any(|execution| {
            execution.node == node && (execution.after.is_some() || execution.status == "failed")
        }) {
            return Err("No previous node session to continue; revise the plan instead".into());
        }
        // A post-publication follow-up edits the user's source directory; the
        // shadow snapshot (if any) was already reclaimed and must not be rebuilt.
        let source_direct = self.source_direct_context(node);
        if source_direct {
            self.require_current_file_contract()?;
        } else {
            self.validate_invalidation(node, true)?;
        }
        // Failed executions also retain a session, even without a result head.
        // Replies on a node's unique terminal workspace update that shared tree
        // directly, so completed descendants remain valid and stay completed.
        let shared_workspace = !source_direct && self.terminal_workspace_for(node).is_some();
        self.sync_failed_node_models(Some(&[node.to_string()]))?;
        self.emit(EventKind::Invalidated {
            nodes: vec![node.into()],
            target: node.into(),
            instruction: instruction.trim().into(),
            human: true,
            literal_slash,
            request_id,
            images,
            workspace: None,
            shared_workspace,
            source_direct,
        })
    }

    /// Re-edit a settled Pi user turn, keeping the abandoned conversation as
    /// another branch in Pi's session file. Only the edited conversation is rerun.
    pub fn edit_node_message(
        &mut self,
        node: &str,
        execution_id: &str,
        old_text: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
    ) -> Result<(), String> {
        self.edit_node_message_with_version(node, execution_id, old_text, instruction, images, None)
    }

    pub fn edit_node_message_with_version(
        &mut self,
        node: &str,
        execution_id: &str,
        old_text: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
        selected_version: Option<usize>,
    ) -> Result<(), String> {
        self.edit_node_message_at(
            node,
            execution_id,
            old_text,
            instruction,
            images,
            selected_version,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn edit_node_message_at(
        &mut self,
        node: &str,
        execution_id: &str,
        old_text: &str,
        instruction: &str,
        images: Option<Vec<ImageAttachment>>,
        selected_version: Option<usize>,
        user_turn_offset: Option<usize>,
    ) -> Result<(), String> {
        if !has_message_content(instruction, images.as_deref()) {
            return Err("Enter a replacement message".into());
        }
        // Completed conversations edit in the source directory: branch the Pi
        // session and record ConversationEdited without rewinding project files
        // or requiring a reclaimed shadow snapshot.
        let source_direct = self.source_direct_context(node);
        if source_direct {
            self.require_current_file_contract()?;
            if self
                .state
                .result_execution
                .as_ref()
                .is_some_and(|e| e.status == "running")
            {
                return Err("Wait for the native result writer or recover its interrupted execution before editing nodes".into());
            }
            if self.state.phase == "planning" {
                return Err("Wait for planning to finish".into());
            }
            if !self.state.approved {
                return Err("Approve the graph before updating a node".into());
            }
            if !self.state.nodes.contains_key(node) {
                return Err("Select a node".into());
            }
        } else {
            self.validate_invalidation(node, false)?;
        }
        let anchor = self
            .state
            .executions
            .iter()
            .find(|execution| {
                execution.id == execution_id
                    && execution.node == node
                    && (execution.completed_at.is_some() || execution.status == "running")
            })
            .ok_or("Select an active node message to edit")?
            .clone();
        // Batch selection decides whether this edit needs private E/L evidence.
        // Source execution must not load a dormant private environment just to
        // branch a conversation; private admission validates it at dispatch.
        let historical_environment = if source_direct || self.batch_workspaces() {
            None
        } else {
            self.environments()?
        };
        if let Some(store) = historical_environment {
            let input = anchor
                .input
                .as_ref()
                .ok_or("Historical environment input is unavailable")?;
            store.validate_result_metadata(input)?;
        }
        let superseded = self.state.superseded_execution_ids.contains(&anchor.id);
        // Resolve the retained prefix from durable events before reading the log,
        // so an abandoned suffix is never materialized.
        let mut retained_end = None;
        let anchor_index = self
            .state
            .executions
            .iter()
            .position(|execution| execution.id == anchor.id)
            .expect("validated edit anchor");
        if superseded && selected_version.is_none() {
            for event in &self.state.events {
                if let EventKind::ConversationEdited {
                    target,
                    from_execution_id,
                    from_output_offset,
                    ..
                } = &event.kind
                {
                    if target != node {
                        continue;
                    }
                    let Some((cut_index, cut)) = self
                        .state
                        .executions
                        .iter()
                        .enumerate()
                        .find(|(_, execution)| execution.id == *from_execution_id)
                    else {
                        continue;
                    };
                    if cut.session_id != anchor.session_id {
                        continue;
                    }
                    if cut_index < anchor_index {
                        retained_end = None;
                    }
                    if cut.id == anchor.id {
                        retained_end = *from_output_offset;
                    }
                }
            }
            let current_session = self.state.executions.iter().rev().find(|execution| {
                execution.node == node
                    && !self.state.superseded_execution_ids.contains(&execution.id)
            });
            if current_session.is_some_and(|execution| execution.session_id != anchor.session_id)
                || retained_end.is_none()
                || (current_session.is_none() && self.state.nodes[node].edit_execution_id.is_none())
            {
                return Err("Select a user turn retained in the active conversation".into());
            }
        }
        // A retained prefix only ever resolves a user row inside itself; a live
        // edit reads the whole log because it must prove the row is unique.
        let logged = self.store.log_bytes(&self.state.run_id, &anchor.id)?;
        let output = if logged > 0 {
            let limit = retained_end.map_or(usize::MAX, |end| end.min(logged));
            self.store
                .execution_log_page(&self.state.run_id, &anchor.id, 0, limit)?
                .content
        } else if anchor.output_bytes == 0 || anchor.output_bytes == anchor.output.len() {
            crate::session_branch::truncate_output(&anchor.output, retained_end)
        } else {
            String::new()
        };
        let user_turn_offset = if user_turn_offset.is_none() && selected_version.is_none() {
            crate::session_branch::unique_output_user_turn_offset(&output, old_text)
        } else {
            user_turn_offset
        };
        if superseded
            && selected_version.is_none()
            && !user_turn_offset
                .zip(retained_end)
                .is_some_and(|(offset, end)| offset < end)
        {
            return Err("Select a user turn retained in the active conversation".into());
        }
        let start = self
            .state
            .events
            .iter()
            .position(|event| {
                matches!(
                &event.kind, EventKind::Started { execution, .. } if execution.id == execution_id
                    )
            })
            .ok_or("Missing execution start")?;
        let claimed_opening_sequence = match &self.state.events[start].kind {
            EventKind::Started {
                message_sequences: Some(seqs),
                ..
            } => seqs.iter().copied().min(),
            _ => None,
        };
        let opening_event_sequence = self.state.events[..start]
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::Invalidated {
                    target,
                    human: true,
                    ..
                }
                | EventKind::ConversationEdited { target, .. }
                    if target == node =>
                {
                    Some(event.sequence)
                }
                _ => None,
            })
            .unwrap_or(self.state.events[start].sequence);
        // Editing a Steer abandons that turn and later turns, not the other
        // user instructions already consumed inside the same execution.
        let withdrawn = self.state.withdrawn_steer_sequences();
        let from_event_sequence = self.state.events[start..]
            .iter()
            .filter(|event| !withdrawn.contains(&event.sequence))
            .find_map(|event| match &event.kind {
                EventKind::Steered {
                    execution_id: owner,
                    instruction,
                    ..
                } if owner == execution_id && instruction.trim() == old_text.trim() => {
                    Some(event.sequence)
                }
                _ => None,
            })
            .unwrap_or(opening_event_sequence);
        let first_id = self
            .state
            .executions
            .iter()
            .find(|execution| execution.session_id == anchor.session_id && execution.node == node)
            .ok_or("Missing Pi session origin")?
            .id
            .clone();
        let session_dir = self.root.join("sessions").join(&first_id);
        let suffix = format!("_{}.jsonl", anchor.session_id);
        let persisted = fs::read_dir(&session_dir).ok().is_some_and(|entries| {
            entries
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().ends_with(&suffix))
        });
        // A failed attempt that exited before Pi created its conversation has
        // no user turn to branch. The edit then replaces the message and the
        // next attempt starts the first turn in the retained session slot. A
        // completed or running conversation still fails closed if its history
        // disappeared, instead of silently losing the abandoned branch.
        let selector = user_turn_offset
            .map(|offset| crate::session_branch::output_user_turn(&output, offset, old_text))
            .transpose()?;
        let session_writer = self
            .state
            .executions
            .iter()
            .rev()
            .find(|execution| {
                execution.node == node
                    && execution.session_id == anchor.session_id
                    && !self.state.superseded_execution_ids.contains(&execution.id)
            })
            .unwrap_or(&anchor);
        let pending = if !persisted && anchor.status == "failed" && selector.is_none() {
            None
        } else {
            Some(crate::session_branch::prepare_node_user_branch(
                &session_dir,
                &anchor.session_id,
                Path::new(&session_writer.worktree),
                old_text,
                anchor.started_at,
                anchor.completed_at.unwrap_or(u64::MAX),
                selector.as_ref(),
            )?)
        };
        let first_turn = pending
            .as_ref()
            .map_or(anchor.id == first_id, |branch| branch.first_user_turn);
        // Distinguish the execution's opening prompt from later Steers. Editing
        // an opening prompt must replace its pre-Started human event too; a
        // recovery attempt must not claim an older execution's opening event.
        let opening_event = self
            .state
            .events
            .iter()
            .position(|event| event.sequence == opening_event_sequence);
        let bound_directive = opening_event.is_some_and(|index| {
            index < start
                && !self.state.events[index + 1..start].iter().any(|event| {
                    matches!(&event.kind,
                EventKind::Started { execution, .. } if execution.node == node)
                })
        });
        let opening_event_sequence = match (bound_directive, claimed_opening_sequence) {
            (true, Some(claimed)) => opening_event_sequence.min(claimed),
            (false, Some(claimed)) => claimed,
            _ => opening_event_sequence,
        };
        let bound_opening = bound_directive || claimed_opening_sequence.is_some();
        let edits_opening = first_turn
            || (bound_opening && pending.as_ref().is_some_and(|turn| turn.first_in_execution));
        let from_event_sequence = if edits_opening {
            opening_event_sequence
        } else if user_turn_offset.is_some() {
            self.state.events[start].sequence
        } else {
            from_event_sequence
        };
        // Validate the exact turn before interrupting anything. Do not wait
        // on backend setup while holding the Run mutex: a retry can validate
        // again after setup finishes and the writer is registered.
        let access = crate::process_control::session_access(&anchor.session_id)?;
        let _gate = access.try_lock().map_err(|_| {
            "Cannot edit while this session is starting; retry after setup finishes".to_string()
        })?;
        let owners = self
            .request_execution_stop(Some(node))?
            .into_iter()
            .map(|(_, id)| crate::process_control::execution_owner(&self.state.run_id, node, &id))
            .collect::<Vec<_>>();
        // A settled or cancelled attempt can still have an idle or dying
        // writer. The stable session scope survives both ownership transfer
        // and a retry after the driver recorded the attempt's failure.
        crate::process_control::stop_owner_and_drain(
            &owners,
            &anchor.session_id,
            std::time::Duration::from_secs(2),
        )?;
        self.sync_failed_node_models(Some(&[node.to_string()]))?;
        let branch = pending.map(|branch| branch.commit()).transpose()?;
        if let Err(error) = self.emit(EventKind::ConversationEdited {
            literal_slash: crate::session_branch::literal_slash_for_edit(
                branch.as_ref(), instruction, images.as_ref().is_some_and(|items| !items.is_empty()),
            ),
            nodes: vec![node.into()],
            target: node.into(),
            instruction: instruction.trim().into(),
            images,
            from_execution_id: execution_id.into(),
            from_event_sequence,
            from_output_offset: user_turn_offset,
            old_instruction: old_text.into(),
            first_turn,
            selected_version,
            source_direct,
        }) {
            return Err(match branch {
                Some(branch) => match branch.rollback() {
                    Ok(()) => error,
                    Err(rollback) => format!("{error}; {rollback}"),
                },
                None => error,
            });
        }
        Ok(())
    }

    /// Only callers that proved the previous input was unstarted may use this
    /// binding. Started/Prepared by themselves are not consumption receipts.
    pub(super) fn bound_node_input(
        &self,
        previous: &Execution,
    ) -> Option<(String, Option<Vec<ImageAttachment>>, bool)> {
        self.state
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::NodeInputBound {
                    execution_id,
                    instruction,
                    images,
                    literal_slash,
                } if execution_id == &previous.id => Some((instruction.clone(), images.clone(), *literal_slash)),
                _ => None,
            })
    }

    /// A node's instruction slot outlives the turn that used it. Once dispatched,
    /// it belongs to that attempt, not every later passive message. Dispatch is
    /// not consumption: a proven unstarted retry restores its bound input below.
    /// Return (include instruction, literal slash) from the same durable event.
    pub(super) fn instruction_delivery(
        &self,
        node: &str,
        messages: &[PendingNodeMessage],
        recover: bool,
    ) -> (bool, bool) {
        let Some(directive) = self
            .state
            .events
            .iter()
            .rev()
            .find(|event| match &event.kind {
                EventKind::Invalidated {
                    target,
                    instruction,
                    images,
                    ..
                } => target == node && has_message_content(instruction, images.as_deref()),
                EventKind::ConversationEdited { target, .. } => target == node,
                EventKind::FeedbackContinuationQueued { node: target, .. } => target == node,
                _ => false,
            })
        else {
            return (true, false);
        };
        let queued = messages
            .iter()
            .any(|message| message.sequence == directive.sequence);
        let dispatched = self.state.events.iter().any(|event| event.sequence > directive.sequence
            && matches!(&event.kind, EventKind::Started { execution, .. }
                if execution.node == node && !self.state.superseded_execution_ids.contains(&execution.id)));
        let literal = matches!(&directive.kind,
            EventKind::ConversationEdited { literal_slash: true, .. }
            | EventKind::Invalidated { literal_slash: true, .. });
        (!queued && (!dispatched || recover), literal)
    }

    /// Post-publication conversations with a completed node edit the user's source
    /// directory directly instead of rebuilding a Graph worktree.
    fn source_direct_context(&self, node: &str) -> bool {
        if self.state.nodes.get(node).is_some_and(|state| {
            state
                .pending_messages
                .first()
                .is_some_and(|message| message.source_direct)
                || ((state.continuation || state.edit_execution_id.is_some())
                    && state.source_direct_recovery)
        }) {
            return true;
        }
        self.batch_workspaces()
            && match self.state.phase.as_str() {
                "completed" => self
                    .state
                    .nodes
                    .get(node)
                    .is_some_and(|state| state.status == "completed"),
                // A running node in `followup` is already executing a
                // source-direct turn; editing it must stay source-direct so it
                // preserves the completed publication and avoids rewinding to a
                // reclaimed private snapshot.
                "followup" => self
                    .state
                    .nodes
                    .get(node)
                    .is_some_and(|state| matches!(state.status.as_str(), "completed" | "running")),
                _ => false,
            }
    }

    /// Refuses an update while a downstream node is still running, because a
    /// changed result would make that run stale. The result comparison itself
    /// happens when the target finishes.
    fn validate_invalidation(
        &self,
        node: &str,
        allow_disjoint_publication: bool,
    ) -> Result<(), String> {
        if self
            .state
            .result_execution
            .as_ref()
            .is_some_and(|e| e.status == "running")
        {
            return Err("Wait for the native result writer or recover its interrupted execution before editing nodes".into());
        }
        if self.state.phase == "planning" {
            return Err("Wait for planning to finish".into());
        }
        if matches!(
            self.state.phase.as_str(),
            "publishing" | "merging" | "publication_failed"
        ) && (!allow_disjoint_publication || !self.private_continuation_during_publication(node))
        {
            return Err("This node shares publication inputs or has no retained private workspace; wait for delivery or retry failed publication".into());
        }
        if !self.state.approved {
            return Err("Approve the graph before updating a node".into());
        }
        if !self.state.nodes.contains_key(node) {
            return Err("Select a node".into());
        }
        self.require_current_file_contract()?;
        let affected = downstream(&self.state.graph, node);
        if self.state.executions.iter().any(|execution| {
            execution.status == "running"
                && execution.node != node
                && affected.contains(&execution.node)
        }) {
            return Err("Steer a running node directly; wait for running downstream nodes before rerunning this node".into());
        }
        if self.state.mergers.iter().any(|merger| {
            merger.status == "running"
                && merger
                    .node
                    .strip_prefix("merge:")
                    .is_some_and(|target| affected.contains(target))
        }) {
            return Err("Wait for running mergers in this branch before updating this node".into());
        }
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        if !self.is_serial()
            && !self.shared_source_workspace()
            && !workspace::is_standard_git(&repository)
        {
            // Explicit node updates must not be blocked by live user edits;
            // they only require the recorded source snapshot to still exist.
            workspace::check_shadow_base(&repository, self.latest_source_head())?;
        }
        Ok(())
    }

    pub fn resolved(&mut self, node: &str) -> Result<(), String> {
        self.require_current_file_contract()?;
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        if self.active()
            || self.state.nodes.get(node).map(|node| node.status.as_str()) != Some("blocked")
        {
            return Err("Pause first and select a blocked node".into());
        }
        let execution = self
            .state
            .executions
            .iter()
            .rev()
            .find(|execution| execution.node == node)
            .filter(|execution| {
                execution.status == "failed" && !self.state.stale_node_attempt(execution)
            })
            .ok_or("No current failed workspace to resolve")?;
        let path = Path::new(&execution.worktree);
        if Self::same_workspace_path(path, &repository) {
            return Err("Source-native nodes have no private Git composition to resolve; retry the node instead".into());
        }
        // Even a recorded preparation head may still be an ancestor in a
        // reused slot. Check ownership before staging any manual edits.
        if self
            .planner_workspace_owner(execution)
            .is_none_or(|owner| owner.id != execution.id)
        {
            return Err("Cannot resolve workspace: its private directory was reassigned".into());
        }
        // Lazy source materialization updates the worker's Job before the
        // durable Prepared event. A composition failure can therefore retain an
        // empty `before`; the owned slot's pinned base is its recovery evidence.
        // Never substitute that ref for a nonempty recorded preparation head.
        let base = if execution.before.is_empty() {
            if !workspace::has_private_git(path) {
                return Err("Cannot resolve workspace: its private preparation evidence is missing".into());
            }
            workspace::git(path, &["rev-parse", "--verify", "refs/pi-n/base^{commit}"]).map_err(
                |error| {
                    format!(
                        "Cannot resolve workspace without its recorded preparation base: {error}"
                    )
                },
            )?
        } else {
            execution.before.clone()
        };
        // Reject missing/discarded history before staging or committing a repair.
        workspace::verify_prepared_ancestor(path, &base)?;
        let exclusions = self.exclusions()?;
        if crate::workspace_view::is_bound(path) {
            crate::graph_merge::finish_project_resolution(path, &exclusions)?;
        }
        // Managed environment scopes are untracked by design; ignore them when
        // checking whether the user finished committing the resolution.
        if !workspace::git(path, &["status", "--porcelain", "--untracked-files=no"])?.is_empty()
            || workspace::git(path, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok()
        {
            return Err("Resolve all conflicts and commit the merge in this worktree first".into());
        }
        let config = self.state.config.as_ref().ok_or("Missing config")?;
        let repository = resolve_repository(&self.root, config)?;
        workspace::verify_prepared_ancestor(path, &base)?;
        let head = workspace::snapshot_node_scoped(
            path,
            &repository,
            node,
            Some(&self.state.run_id),
            &exclusions,
        )?;
        // This was a preparation failure, not a completed node task. Commit
        // the resolved inputs without emitting a fictitious Finished event.
        self.emit(EventKind::WorkspaceResolved {
            execution_id: execution.id.clone(),
            head,
            nodes: downstream(&self.state.graph, node).into_iter().collect(),
        })
    }
}

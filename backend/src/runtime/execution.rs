//! Runtime execution operations.
use super::*;

impl Runtime {
    pub fn jobs(&mut self) -> Result<Vec<Job>, String> {
        self.jobs_with_publication(true)
    }

    /// Terminal result sets match when they contain exactly the same commits;
    /// order follows plan terminals and is not stable across revisions.
    /// Terminal results that still need delivery. A completed publication
    /// already wrote the listed heads into the source, so asking publication to
    /// compose them again adds nothing and can fail once their internal objects
    /// are reclaimed.
    pub(super) fn undelivered_heads(published: &[String], heads: &[String]) -> Vec<String> {
        heads
            .iter()
            .filter(|head| !published.contains(head))
            .cloned()
            .collect()
    }

    /// During a live Planner revision, schedule ready nodes but defer publishing
    /// or settling until the new graph has been committed (or planning failed).
    pub fn jobs_with_publication(&mut self, allow_publication: bool) -> Result<Vec<Job>, String> {
        self.jobs_with_pending_feedback(allow_publication, &[])
    }

    pub(crate) fn jobs_with_pending_feedback(
        &mut self,
        allow_publication: bool,
        pending_sources: &[&str],
    ) -> Result<Vec<Job>, String> {
        let mut jobs = Vec::new();
        if let Err(error) = self.collect_jobs(allow_publication, pending_sources, &mut jobs) {
            if jobs.is_empty() {
                return Err(error);
            }
            // Synchronous callers must service the committed prefix first.
            // Unadmitted nodes remain ready for a subsequent scheduling pass.
            eprintln!("Partial dispatch; remaining nodes not admitted: {error}");
        }
        Ok(jobs)
    }

    /// A job is handed to the caller as soon as its Started transaction commits.
    /// A later admission error must never drop reservations that already exist.
    pub(crate) fn collect_jobs(
        &mut self,
        allow_publication: bool,
        pending_sources: &[&str],
        jobs: &mut Vec<Job>,
    ) -> Result<(), String> {
        let publishing = matches!(self.state.phase.as_str(), "publishing" | "merging");
        if !self.state.approved
            || self.result_writer_active()
            || self.state.paused
            || matches!(
                self.state.phase.as_str(),
                "publication_failed" | "completed"
            )
        {
            return Ok(());
        }
        self.require_current_file_contract()?;
        if !publishing {
            self.drain_feedback()?;
            self.restore_private_batch()?;
        }
        let batch_workspaces = self.batch_workspaces();
        // Workspace preparation gates private handoff/switching, but shared
        // source workers may fill free slots as soon as dependencies resolve.
        let config = self.state.effective_config().ok_or("Missing config")?;
        // Adaptive preparation validates source only when dispatch/handoff is
        // possible. Do not abandon active workers over an idle admission check.
        // Legacy admission still validates before scheduling; perform() checks
        // again before filesystem work in either mode.
        let resolved_repository = if !batch_workspaces {
            Some(resolve_repository(&self.root, &config)?)
        } else {
            None
        };
        #[cfg(not(feature = "fixture"))]
        if !self.is_serial() && !batch_workspaces {
            crate::native::require_graph_execution()?;
        }
        // Only Graph nodes share this Run's worker slots. There is no cap on
        // concurrent Runs, Planners, or sessions belonging to different Runs.
        // Serial has exactly one node and is not subject to a Graph worker cap.
        let running = self
            .state
            .nodes
            .values()
            .filter(|state| state.status == "running")
            .count();
        let available = if self.is_serial() {
            1usize.saturating_sub(running)
        } else {
            let limit = if config.max_parallel == 0 {
                DEFAULT_MAX_PARALLEL
            } else {
                config.max_parallel.min(MAX_GRAPH_NODE_WORKERS)
            };
            limit.saturating_sub(running)
        };
        let mut busy_feedback = self.busy_feedback_nodes(pending_sources);
        // A completed review may still be waiting for its affected running
        // branch to drain. Its consumers must not start on the stale verdict.
        // This is distinct from the feedback target's scope: a consumer of
        // the review is not necessarily downstream of that target.
        for source in pending_sources.iter().copied().chain(
            self.state
                .pending_feedback
                .iter()
                .map(|item| item.from.as_str()),
        ) {
            busy_feedback.extend(downstream(&self.state.graph, source));
        }
        // Build dispatch-local indexes once; never cache readiness across graph
        // revisions, feedback invalidation or completed worker returns.
        let mut dependencies: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for edge in self.state.graph.edges.iter().filter(|edge| !edge.feedback) {
            dependencies
                .entry(edge.to.clone())
                .or_default()
                .push(edge.from.clone());
        }
        loop {
            let blocked: Vec<_> = self
                .state
                .graph
                .nodes
                .iter()
                .filter(|node| {
                    !busy_feedback.contains(&node.id)
                        && matches!(
                            self.state.nodes[&node.id].status.as_str(),
                            "waiting" | "dirty"
                        )
                        && dependencies.get(&node.id).is_some_and(|parents| {
                            parents.iter().any(|parent| {
                                matches!(
                                    self.state.nodes[parent].status.as_str(),
                                    "failed" | "blocked"
                                )
                            })
                        })
                })
                .map(|node| node.id.clone())
                .collect();
            if blocked.is_empty() {
                break;
            }
            for node in blocked {
                self.emit(EventKind::Blocked {
                    node,
                    error: "Required upstream branch failed or is blocked".into(),
                })?;
            }
        }
        let running_nodes: BTreeSet<_> = self
            .state
            .executions
            .iter()
            .filter(|execution| execution.status == "running")
            .map(|execution| execution.node.as_str())
            .collect();
        let mut ready: Vec<_> = self
            .state
            .graph
            .nodes
            .iter()
            .filter(|node| {
                !busy_feedback.contains(&node.id)
                    && matches!(
                        self.state.nodes[&node.id].status.as_str(),
                        "waiting" | "dirty"
                    )
                    && !running_nodes.contains(node.id.as_str())
                    && dependencies.get(&node.id).is_none_or(|parents| {
                        parents
                            .iter()
                            .all(|parent| self.state.nodes[parent].status == "completed")
                    })
            })
            .cloned()
            .collect();
        if publishing {
            ready.retain(|node| self.private_continuation_during_publication(&node.id));
        }
        // Unfinished private members retry before delivery or new dispatch.
        // Select retries before the slot cap so newly ready nodes cannot
        // displace a failed or paused member of the retained batch.
        if ready
            .iter()
            .any(|node| self.retained_private_continuation(&node.id).is_some())
        {
            ready.retain(|node| self.retained_private_continuation(&node.id).is_some());
        }
        // Shared mode keeps dependency-driven refill. Private mode binds a
        // whole visible topology batch before applying the worker cap.
        if let Some(plan) = &self.state.plan {
            ready.sort_by_key(|node| {
                plan.execution_batches
                    .iter()
                    .position(|layer| layer.contains(&node.id))
                    .unwrap_or(usize::MAX)
            });
        }
        if !publishing && batch_workspaces {
            if !self.state.private_batch.is_empty() {
                ready.retain(|node| {
                    self.state.private_batch.contains(&node.id)
                        || self.retained_private_continuation(&node.id).is_some()
                });
                // A held batch may need an earlier source-native parent to
                // recover. Never mix its source dispatch with private peers.
                if ready
                    .iter()
                    .any(|node| self.source_batch_recovery(&node.id))
                {
                    ready.retain(|node| self.source_batch_recovery(&node.id));
                }
            } else if self.starts_private_batch(ready.len().min(available))
                && !ready
                    .iter()
                    .any(|node| self.retained_private_continuation(&node.id).is_some())
            {
                let batch = self.topology_batch(&[ready[0].id.clone()]);
                let count = ready
                    .iter()
                    .filter(|node| batch.contains(&node.id))
                    .count()
                    .min(available);
                // Do not turn a mixed ready group into a smaller shared group
                // by applying a private-only restriction before mode selection.
                if self.starts_private_batch(count) {
                    ready.retain(|node| batch.contains(&node.id));
                }
            }
        }
        ready.truncate(available);
        let undelivered_feedback_turns = match self.prepare_feedback_continuations(&ready) {
            Ok(pending) => pending,
            // The driver owns live completion channels. Do not unwind it over
            // an admission error before unrelated workers have been settled.
            Err(_) if self.active() => return Ok(()),
            Err(error) => return Err(error),
        };
        let resolved_repository = match resolved_repository {
            Some(repository) => repository,
            None => match self
                .prepare_execution_batch(&ready, allow_publication && pending_sources.is_empty())?
            {
                Some(repository) => repository,
                None => return Ok(()),
            },
        };
        let shared_source = !publishing && self.shared_source_workspace();
        let mut config = self.state.effective_config().ok_or("Missing config")?;
        if shared_source {
            // Retain private E/L evidence in the Run, but never bind it to source.
            config.environment = None;
        }
        let source_direct_run = shared_source
            || (!batch_workspaces
                && (self.state.phase == "followup"
                    || self.state.nodes.values().any(|node| {
                        node.pending_messages
                            .first()
                            .is_some_and(|message| message.source_direct)
                    })));
        let materialize_source = !source_direct_run
            && !self.is_serial()
            && (!workspace::is_standard_git(&resolved_repository)
                || self.latest_source_head().is_empty())
            && self.job_source_is_fresh(&resolved_repository)?;
        for node in ready {
            let source_direct_run = source_direct_run
                || (!batch_workspaces
                    && self.state.nodes[&node.id].continuation
                    && self.state.nodes[&node.id].source_direct_recovery);
            let id = Uuid::new_v4().to_string();
            // Dependency nodes normally take over their parent's physical workspace.
            let mut source_head = if self.is_serial() || shared_source {
                String::new()
            } else {
                self.latest_source_head().to_owned()
            };
            let parent_names = dependencies.get(&node.id).cloned().unwrap_or_default();
            let mut parent_heads = parent_names
                .iter()
                .map(|parent| {
                    self.state.nodes[parent]
                        .head
                        .clone()
                        .ok_or("Ready node has no completed parent head")
                })
                .collect::<Result<Vec<_>, _>>()?;
            if batch_workspaces {
                parent_heads
                    .retain(|head| !head.is_empty() && !self.state.published_heads.contains(head));
            }
            let mut before = if self.is_serial() || source_direct_run {
                String::new()
            } else {
                self.state.nodes[&node.id]
                    .head
                    .clone()
                    .filter(|head| {
                        !head.is_empty()
                            && (!batch_workspaces
                                || self.state.nodes[&node.id].edit_execution_id.is_some()
                                || !self.state.published_heads.contains(head))
                    })
                    .unwrap_or_else(|| source_head.clone())
            };
            let feedback_undelivered = undelivered_feedback_turns.contains(&node.id);
            let queued_messages = self.state.nodes[&node.id].pending_messages.clone();
            let message_sequences = queued_messages
                .iter()
                .map(|message| message.sequence)
                .collect::<Vec<_>>();
            let resolved_private = self
                .retained_private_continuation(&node.id)
                .is_some_and(|previous| previous.status == "resolved");
            let feedback_rebase = self.state.nodes[&node.id]
                .feedback_continuation
                .as_ref()
                .is_some_and(|input| !input.dispatched);
            let pending_followup = self.state.node_has_pending_followup(&node.id);
            let continuation = !feedback_rebase
                && (self.state.nodes[&node.id].continuation || resolved_private)
                && !pending_followup;
            // Pi writes the session file when it creates the conversation, before
            // the first turn. A startup failure (process exit, extension load
            // error, interrupted preparation) leaves the execution's session
            // directory empty, so there is no conversation to resume.
            let session_missing = |previous: &Execution| self.node_session_missing(previous);
            let resume = if feedback_rebase {
                let anchor = &self.state.nodes[&node.id]
                    .feedback_continuation
                    .as_ref()
                    .expect("feedback continuation")
                    .anchor_execution_id;
                Some(
                    self.state
                        .executions
                        .iter()
                        .find(|execution| {
                            execution.id == *anchor
                                && execution.node == node.id
                                && !self.state.superseded_execution_ids.contains(&execution.id)
                        })
                        .ok_or("Feedback continuation history is unavailable")?,
                )
            } else if continuation || feedback_undelivered {
                self.state.executions.iter().rev().find(|execution| {
                    execution.node == node.id
                        && (execution.status == "failed"
                            || (resolved_private && execution.status == "resolved"))
                        && execution.completed_at.is_some()
                        && !self.state.superseded_execution_ids.contains(&execution.id)
                })
            } else if self.state.nodes[&node.id].human_instruction {
                let anchor = self.state.nodes[&node.id].edit_execution_id.as_deref();
                let previous = self
                    .state
                    .executions
                    .iter()
                    .rev()
                    .find(|execution| {
                        execution.node == node.id
                            && execution.completed_at.is_some()
                            && anchor.is_none_or(|id| execution.id == id)
                    })
                    .ok_or("No previous node session to continue")?;
                if session_missing(previous)
                    && self.state.nodes[&node.id].feedback_workspace.is_some()
                {
                    let input = self.state.nodes[&node.id]
                        .feedback_workspace
                        .as_ref()
                        .ok_or("Missing feedback input")?;
                    Some(
                        self.state
                            .executions
                            .iter()
                            .find(|execution| execution.id == input.target_execution_id)
                            .ok_or("Missing original target session")?,
                    )
                } else {
                    Some(previous)
                }
            } else {
                None
            };
            // Feedback keeps memory, not the invalidated tree (including any
            // partial files of a writer stopped by the feedback). Workspace and
            // environment selection must follow the fresh parent inputs.
            let workspace_resume = resume.filter(|_| !feedback_rebase);
            // A user pause only splits one logical attempt into separate
            // execution records. Capture this before preparation recovery can
            // turn continuation into an initial launch without a Pi session.
            let continued_attempt = resume
                .filter(|previous| {
                    continuation && self.state.execution_stop_requests.contains(&previous.id)
                })
                .map(|previous| previous.attempt);
            // Session continuation and physical workspace recovery are distinct:
            // a first preparation may have stopped before Pi accepted any task.
            // A human follow-up after an attempt that died during startup (for
            // example while loading an extension) has the same problem: there is
            // no persisted conversation to resume, but the attempt's workspace
            // and session slot must be retained and the task sent again.
            let stopped_recovery = continuation
                && resume.is_some_and(|previous| {
                    if !self.state.execution_stop_requests.contains(&previous.id)
                        || self.state.nodes[&node.id].human_instruction
                        || self.state.nodes[&node.id]
                            .feedback_workspace
                            .as_ref()
                            .is_some_and(|input| !input.additional_sources.is_empty())
                        || self.state.executions.iter().any(|execution| {
                            execution.node == node.id
                                && (self.execution_has_session_activity(execution)
                                    || execution.status == "completed")
                        })
                    {
                        return false;
                    }
                    session_missing(previous)
                });
            // A missing file alone does not prove Pi never ran: a session can
            // have been removed after tools executed. Fail closed if any attempt
            // in that session has model/tool activity or a completed turn, while
            // still allowing recovery when only startup lifecycle lines were
            // emitted before Pi persisted a session file.
            let no_unfinished_activity = |previous: &Execution| {
                self.state
                    .executions
                    .iter()
                    .rev()
                    .filter(|execution| {
                        execution.node == previous.node
                            && execution.session_id == previous.session_id
                    })
                    .take_while(|execution| execution.status != "completed")
                    .all(|execution| !self.execution_has_session_activity(execution))
            };
            let no_session_activity = |previous: &Execution| {
                no_unfinished_activity(previous)
                    && !self.state.executions.iter().any(|execution| {
                        execution.node == previous.node
                            && execution.session_id == previous.session_id
                            && execution.status == "completed"
                    })
            };
            let has_completed_history = |previous: &Execution| {
                self.state.executions.iter().any(|execution| {
                    execution.node == previous.node
                        && !self.state.superseded_execution_ids.contains(&execution.id)
                        && (execution.status == "completed"
                            || self.state.nodes[&node.id]
                                .feedback_continuation
                                .as_ref()
                                .is_some_and(|input| {
                                    input.anchor_execution_id == execution.id
                                        && (self.execution_has_session_activity(execution)
                                            || !session_missing(execution))
                                }))
                })
            };
            let repaired_merger = (!self.is_serial() && !source_direct_run)
                .then(|| self.repaired_node_merger(&node.id).cloned())
                .flatten();
            // A feedback or source-direct follow-up can fail before its fork
            // was created. Resume the original completed node session and send
            // the already-recorded follow-up, rather than losing its history.
            let fallback_anchor = if (continuation
                || pending_followup
                || feedback_undelivered
                || repaired_merger.is_some())
                && resume.is_some_and(|previous| {
                    session_missing(previous) && no_session_activity(previous)
                }) {
                let node_state = &self.state.nodes[&node.id];
                let anchor = if let Some(input) = &node_state.feedback_continuation {
                    self.state.executions.iter().find(|execution| {
                        execution.id == input.anchor_execution_id && execution.node == node.id
                    })
                } else if let Some(input) = &node_state.feedback_workspace {
                    self.state
                        .executions
                        .iter()
                        .find(|execution| execution.id == input.target_execution_id)
                } else if source_direct_run || node_state.human_instruction {
                    self.state.executions.iter().rev().find(|execution| {
                        execution.node == node.id
                            && execution.status == "completed"
                            && !self.state.superseded_execution_ids.contains(&execution.id)
                    })
                } else {
                    None
                };
                anchor.filter(|execution| {
                    (execution.status == "completed" || node_state.feedback_continuation.is_some())
                        && !self.state.superseded_execution_ids.contains(&execution.id)
                        && !session_missing(execution)
                })
            } else {
                None
            };
            // An existing Pi session may contain earlier, active turns while
            // THIS dispatch failed before launch. Its complete bound input is
            // still unread: neither a stale human_instruction flag nor activity
            // from an older attempt may turn it into a prompt-less continuation.
            // Feedback descendants keep their stricter delivery-boundary check.
            let unstarted_bound_input = (continuation
                || pending_followup
                || repaired_merger.is_some())
                && !feedback_rebase
                && self.state.nodes[&node.id].feedback_continuation.is_none()
                && self.state.nodes[&node.id].edit_execution_id.is_none()
                && resume.is_some_and(|previous| {
                    !session_missing(previous)
                        && previous.pid.is_none()
                        && self.state.execution_is_preparation_only(previous)
                        // A first session file may already contain its opening
                        // turn (including legacy/imported launch evidence). This
                        // extra proof applies only to an appended/resumed input.
                        && self.state.events.iter().any(|event| matches!(&event.kind,
                            EventKind::Started { execution, fresh_restart: false, .. } if execution.id == previous.id))
                        && self.state.events.iter().any(|event| matches!(&event.kind,
                            EventKind::NodeInputBound { execution_id, .. } if execution_id == &previous.id))
                });
            let unstarted_followup = feedback_undelivered || unstarted_bound_input;
            let failed_before_session = self.state.nodes[&node.id].human_instruction
                && resume.is_some_and(|previous| {
                    previous.status == "failed"
                        && session_missing(previous)
                        && no_session_activity(previous)
                        && !has_completed_history(previous)
                });
            let stopped_during_preparation = resume.is_some_and(|previous| {
                self.state.events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        EventKind::Failed {
                            execution_id: Some(id),
                            error,
                            ..
                        } if id == &previous.id
                            && error.starts_with("Application stopped during this execution")
                    )
                })
            });
            let preparation_recovery = (self
                .state
                .config
                .as_ref()
                .and_then(|config| config.environment.as_ref())
                .is_some()
                || stopped_during_preparation)
                && resume.is_some_and(|previous| {
                    self.state.execution_is_preparation_only(previous)
                        && session_missing(previous)
                        && no_session_activity(previous)
                        && !has_completed_history(previous)
                });
            let missing_initial_session = continuation
                && resume.is_some_and(|previous| {
                    let interrupted = self.state.execution_stop_requests.contains(&previous.id)
                        || self.state.events.iter().any(|event| {
                            matches!(&event.kind,
                        EventKind::Failed { execution_id: Some(id), error, .. }
                            if id == &previous.id && is_interrupted_error(error))
                        });
                    !interrupted
                        && session_missing(previous)
                        && no_session_activity(previous)
                        && !has_completed_history(previous)
                });
            let initial_recovery = stopped_recovery
                || failed_before_session
                || preparation_recovery
                || missing_initial_session;
            // Feedback descendants have their own Pi delivery boundary. Other
            // unstarted turns recover the complete dispatch, including feedback
            // target instructions, edits and every already-claimed user input.
            let recover_input =
                (initial_recovery || fallback_anchor.is_some() || unstarted_followup)
                    && !feedback_rebase
                    && self.state.nodes[&node.id].feedback_continuation.is_none()
                    && self.state.nodes[&node.id].edit_execution_id.is_none();
            let input_previous = recover_input
                .then(|| {
                    self.state.executions.iter().rev().find(|execution| {
                        execution.node == node.id
                            && !self.state.superseded_execution_ids.contains(&execution.id)
                    })
                })
                .flatten()
                .filter(|execution| matches!(execution.status.as_str(), "failed" | "resolved"));
            let retry_input = input_previous.and_then(|previous| self.bound_node_input(previous));
            if input_previous.is_some() && retry_input.is_none() {
                return Err(
                    "Missing durable node input binding; cannot recover this attempt".into(),
                );
            }
            let continuation = continuation
                && !initial_recovery
                && fallback_anchor.is_none()
                && !unstarted_followup
                && queued_messages.is_empty();
            let preserved_workspace = workspace_resume
                .filter(|previous| {
                    matches!(previous.status.as_str(), "failed" | "resolved")
                        && !self.is_serial()
                        && !source_direct_run
                        && !Self::same_workspace_path(Path::new(&previous.worktree), &resolved_repository)
                        && self.state.nodes[&node.id].edit_execution_id.is_none()
                        && self.state.nodes[&node.id].feedback_workspace.as_ref()
                            .is_none_or(|input| !input.additional_sources.is_empty())
                })
                .and_then(|previous| {
                    // A preparation-only retry may have failed before emitting
                    // Prepared. Find the last prepared failed attempt in this
                    // session, but never reach across a completed result or edit.
                    self.state.executions.iter().rev()
                        .filter(|execution| {
                            execution.node == previous.node
                                && execution.session_id == previous.session_id
                                && Self::same_workspace_path(Path::new(&execution.worktree), Path::new(&previous.worktree))
                                && !self.state.superseded_execution_ids.contains(&execution.id)
                        })
                        .take_while(|execution| matches!(execution.status.as_str(), "failed" | "resolved"))
                        .find(|execution| self.state.events.iter().any(|event| matches!(
                            &event.kind, EventKind::Prepared { execution_id, .. }
                                | EventKind::WorkspaceResolved { execution_id, .. } if execution_id == &execution.id
                        )))
                        .cloned()
                        .map(|mut execution| {
                            // Manual composition repair is a retained input,
                            // not a publishable result or a reason to reset cwd.
                            if let Some(head) = self.state.events.iter().rev().find_map(|event| match &event.kind {
                                EventKind::WorkspaceResolved { execution_id, head, .. }
                                    if execution_id == &execution.id => Some(head),
                                _ => None,
                            }) {
                                execution.before = head.clone();
                            }
                            execution
                        })
                });
            let mut materialize_source = materialize_source;
            if let Some(previous) = &preserved_workspace {
                before = previous.before.clone();
                if self.retained_private_continuation(&node.id).is_some() {
                    // An already-started handoff (including older schedulers'
                    // sibling delivery) can advance the Run baseline. This
                    // writer still owns its prepared inputs, including across retries before Prepared.
                    // Pin only this Job; never rewind the Run's latest source or
                    // recollect it over retained partial work. Parent/ownership
                    // and prepared-ancestry checks still run in perform().
                    source_head = before.clone();
                    materialize_source = false;
                }
            } else if let Some(merger) = &repaired_merger {
                if let Some(resolved_head) = merger.after.as_deref().filter(|head| !head.is_empty())
                {
                    before = resolved_head.to_string();
                    if source_head.is_empty() {
                        source_head = self.state.publication_base().to_owned();
                    }
                    materialize_source = false;
                }
            }
            let feedback_workspace = if batch_workspaces {
                None // prior private results are already in the batch's source baseline
            } else {
                self.state.nodes[&node.id].feedback_workspace.clone()
            };
            let fresh_path = || self.fresh_workspace_path(&node.id);
            let busy = |path: &Path| self.allocation_workspace_reserved(path, Some(&node.id));
            let shared_terminal = (!feedback_rebase && self.state.nodes[&node.id].shared_workspace)
                .then(|| self.terminal_workspace_for(&node.id))
                .flatten()
                .and_then(|terminal| {
                    let owner = self.planner_workspace_owner(terminal)?;
                    if owner.id == terminal.id {
                        return Some(terminal);
                    }
                    // A prior ancestor follow-up can own the same terminal
                    // view now. Use that completed owner's current input,
                    // while keeping a later failed occupant reserved.
                    (owner.status == "completed"
                        && (owner.node == node.id
                            || owner.workspace_lineage.contains(&terminal.node))
                        && owner.after.as_ref() == self.state.nodes[&terminal.node].head.as_ref())
                    .then_some(owner)
                })
                .filter(|execution| {
                    !Self::same_workspace_path(Path::new(&execution.worktree), &resolved_repository)
                });
            let mut inherit_workspace = false;
            let mut workspace_lineage = BTreeSet::new();
            let worktree = if let Some(input) = &feedback_workspace {
                for source in input.sources() {
                    if let Some(execution) = self
                        .state
                        .executions
                        .iter()
                        .find(|execution| execution.id == source.source_execution_id)
                    {
                        workspace_lineage.extend(execution.workspace_lineage.iter().cloned());
                    }
                }
                if input.additional_sources.is_empty() {
                    input.worktree.clone()
                } else {
                    // Compose into a target-owned slot: sending evidence stays
                    // immutable even if a Merger or repair fails halfway through.
                    // A failed prepared attempt continues in its own partial tree.
                    let prepared_failure = preserved_workspace.as_ref().filter(|previous| {
                        previous.status == "failed" && Path::new(&previous.worktree).is_dir()
                    });
                    prepared_failure
                        .map(|previous| previous.worktree.clone())
                        .unwrap_or_else(fresh_path)
                }
            } else if self.is_serial() || source_direct_run {
                resolved_repository.to_string_lossy().into_owned()
            } else if let Some(merger) = &repaired_merger {
                if parent_names.len() > 1 {
                    workspace_lineage.extend(self.dependency_ancestors(&node.id));
                } else if let Some(previous) = self.state.executions.iter().rev().find(|exec| {
                    exec.node == node.id
                        && !self.state.superseded_execution_ids.contains(&exec.id)
                }) {
                    workspace_lineage.extend(previous.workspace_lineage.iter().cloned());
                }
                merger.worktree.clone()
            } else if let Some(terminal) = shared_terminal {
                before = self
                    .state
                    .nodes
                    .get(&terminal.node)
                    .and_then(|state| state.head.clone())
                    .or_else(|| terminal.after.clone())
                    .unwrap_or_else(|| source_head.clone());
                workspace_lineage.extend(terminal.workspace_lineage.iter().cloned());
                let path = Path::new(&terminal.worktree);
                // This is a handoff of the current terminal owner, not idle
                // allocation. Unrelated jobs still cannot recycle this slot.
                if self
                    .planner_workspace_owner(terminal)
                    .is_some_and(|owner| owner.id == terminal.id)
                    && !self.workspace_reserved(path, Some(&node.id))
                {
                    if path.is_dir() {
                        inherit_workspace = self.workspace_has_head(path, &before);
                        terminal.worktree.clone()
                    } else if let Some(idle) = self.idle_workspace_path() {
                        idle.to_string_lossy().into()
                    } else {
                        terminal.worktree.clone()
                    }
                } else {
                    self.idle_workspace_path()
                        .map(|path| path.to_string_lossy().into())
                        .unwrap_or_else(fresh_path)
                }
            } else if let Some(previous) = workspace_resume {
                let path = Path::new(&previous.worktree);
                workspace_lineage.extend(previous.workspace_lineage.iter().cloned());
                if self.retained_private_continuation(&node.id).is_some() {
                    // Missing or damaged retained work must fail in preparation,
                    // not silently adopt an idle sibling's directory. This also
                    // keeps repeated failed preparations on the original slot.
                    inherit_workspace = path.is_dir() && self.workspace_has_head(path, &before);
                    previous.worktree.clone()
                } else if Self::same_workspace_path(path, &resolved_repository) {
                    // Promotion forks this node's own conversation, never the
                    // source directory or another node's session.
                    fresh_path()
                } else if !busy(path) {
                    if path.is_dir() {
                        inherit_workspace = self.workspace_has_head(path, &before);
                        previous.worktree.clone()
                    } else if self
                        .state
                        .config
                        .as_ref()
                        .and_then(|config| config.environment.as_ref())
                        .is_some()
                    {
                        previous.worktree.clone()
                    } else if let Some(idle) = self.idle_workspace_path() {
                        idle.to_string_lossy().into()
                    } else {
                        previous.worktree.clone()
                    }
                } else {
                    self.idle_workspace_path()
                        .map(|path| path.to_string_lossy().into())
                        .unwrap_or_else(fresh_path)
                }
            } else {
                let parent_executions: Vec<_> = parent_names
                    .iter()
                    .filter_map(|parent| self.latest_node_execution(parent))
                    .filter(|execution| {
                        !Self::same_workspace_path(
                            Path::new(&execution.worktree),
                            &resolved_repository,
                        )
                    })
                    .collect();
                let inherited_parent = parent_executions.iter().find(|execution| {
                    let path = Path::new(&execution.worktree);
                    self.has_single_consumer(&execution.node)
                        && self
                            .planner_workspace_owner(execution)
                            .is_some_and(|owner| owner.id == execution.id)
                        && path.is_dir()
                        && !self.workspace_reserved(path, Some(&node.id))
                });
                let available_parent = inherited_parent.or_else(|| {
                    parent_executions.iter().find(|execution| {
                        self.has_single_consumer(&execution.node)
                            && self
                                .planner_workspace_owner(execution)
                                .is_some_and(|owner| owner.id == execution.id)
                            && !self
                                .workspace_reserved(Path::new(&execution.worktree), Some(&node.id))
                    })
                });
                if let Some(parent) = available_parent {
                    // A one-to-one edge is a physical handoff. Fan-in folds all
                    // dependency lineages into the selected parent's live slot.
                    if parent_executions.len() > 1 {
                        workspace_lineage.extend(self.dependency_ancestors(&node.id));
                    } else {
                        workspace_lineage.extend(parent.workspace_lineage.iter().cloned());
                        workspace_lineage.insert(parent.node.clone());
                    }
                    let selected_path = if inherited_parent.is_some() {
                        parent.worktree.clone()
                    } else if parent_executions.len() == 1
                        && !self.has_single_consumer(&parent.node)
                    {
                        // Fan-out branches must never claim the same parent slot:
                        // allocate each private directory and copy the parent once.
                        fresh_path()
                    } else {
                        self.idle_workspace_path()
                            .map(|path| path.to_string_lossy().into())
                            .unwrap_or_else(|| parent.worktree.clone())
                    };
                    let parent_head = self.state.nodes[&parent.node]
                        .head
                        .clone()
                        .or_else(|| parent.after.clone())
                        .unwrap_or_else(|| source_head.clone());
                    inherit_workspace = parent_names.len() == 1
                        && self.workspace_has_head(Path::new(&selected_path), &parent_head);
                    selected_path
                } else {
                    if parent_executions.len() > 1 {
                        workspace_lineage.extend(self.dependency_ancestors(&node.id));
                    } else if let Some(parent) = parent_executions.first() {
                        if self.has_single_consumer(&parent.node) {
                            workspace_lineage.extend(parent.workspace_lineage.iter().cloned());
                            workspace_lineage.insert(parent.node.clone());
                        }
                    }
                    self.idle_workspace_path()
                        .map(|path| path.to_string_lossy().into())
                        .unwrap_or_else(fresh_path)
                }
            };
            let copy_from_workspace = if !self.is_serial() && !Path::new(&worktree).is_dir() {
                if feedback_workspace.is_some() {
                    None
                } else if parent_names.is_empty() {
                    Some(resolved_repository.to_string_lossy().into_owned())
                } else if let Some(terminal) = shared_terminal.filter(|terminal| {
                    !busy(Path::new(&terminal.worktree)) && Path::new(&terminal.worktree).is_dir()
                }) {
                    Some(terminal.worktree.clone())
                } else if let Some(previous) = workspace_resume.filter(|previous| {
                    !busy(Path::new(&previous.worktree)) && Path::new(&previous.worktree).is_dir()
                }) {
                    Some(previous.worktree.clone())
                } else {
                    parent_names
                        .iter()
                        .filter_map(|parent| self.latest_node_execution(parent))
                        .find(|execution| {
                            (!busy(Path::new(&execution.worktree))
                                || parent_names.len() == 1
                                    && !self.has_single_consumer(&execution.node))
                                && Path::new(&execution.worktree).is_dir()
                        })
                        .map(|execution| execution.worktree.clone())
                }
            } else {
                None
            };
            workspace_lineage.insert(node.id.clone());
            if !shared_source
                && self.state.executions.iter().any(|execution| {
                    execution.status == "running"
                        && Self::same_workspace_path(
                            Path::new(&execution.worktree),
                            Path::new(&worktree),
                        )
                })
            {
                continue;
            }
            let workspace_lineage: Vec<_> = workspace_lineage.into_iter().collect();
            // A prepared failed attempt continues in its retained tree without
            // forking: the Pi session already lives at that cwd.
            let session_fork = fallback_anchor
                .or(resume)
                .filter(|previous| {
                    fallback_anchor.is_some()
                        || (!initial_recovery
                            && (feedback_rebase
                                || !Self::same_workspace_path(
                                    Path::new(&previous.worktree),
                                    Path::new(&worktree),
                                )
                                || feedback_workspace.as_ref().is_some_and(|input| {
                                    input.additional_sources.is_empty()
                                        || preserved_workspace.is_none()
                                })))
                })
                .map(|previous| {
                    let mut source = previous.clone();
                    source.id = self
                        .state
                        .executions
                        .iter()
                        .find(|execution| {
                            execution.node == node.id && execution.session_id == previous.session_id
                        })
                        .map(|execution| execution.id.clone())
                        .unwrap_or_else(|| previous.id.clone());
                    source
                });
            let resume_execution_id = resume.filter(|_| session_fork.is_none()).map(|previous| {
                self.state
                    .executions
                    .iter()
                    .find(|execution| {
                        execution.node == node.id && execution.session_id == previous.session_id
                    })
                    .map(|execution| execution.id.clone())
                    .unwrap_or_else(|| previous.id.clone())
            });
            let mut execution = Execution {
                id: id.clone(),
                node: node.id.clone(),
                revision: self.state.nodes[&node.id].revision,
                attempt: continued_attempt.unwrap_or_else(|| {
                    self.state
                        .executions
                        .iter()
                        .filter(|execution| execution.node == node.id)
                        .map(|execution| execution.attempt)
                        .max()
                        .unwrap_or(0)
                        + 1
                }),
                session_id: resume
                    .filter(|_| session_fork.is_none())
                    .map(|previous| previous.session_id.clone())
                    .unwrap_or_else(|| {
                        #[cfg(not(feature = "fixture"))]
                        if self.is_serial() && self.state.executions.is_empty()
                            && engine::home::is_bound(&self.state.run_id)
                        {
                            return self.state.run_id.clone();
                        }
                        Uuid::new_v4().to_string()
                    }),
                worktree,
                before,
                workspace_lineage,
                after: None,
                input: None,
                result: None,
                status: "running".into(),
                output: String::new(),
                output_bytes: 0,
                pid: None,
                started_at: now(),
                completed_at: None,
                metrics: None,
            };
            // Record the selected Node Agent model before launch so session
            // details can show what this attempt will actually use. Completion
            // replaces this placeholder with parsed live metrics.
            // Explicit per-node selections survive conversation profile saves.
            // Dispatched jobs keep immutable config and metrics.
            let node_state = &self.state.nodes[&node.id];
            let node_settings = node_state
                .model_config
                .as_ref()
                .filter(|_| node_state.model_override)
                .cloned()
                .or_else(|| {
                    self.state
                        .model_config
                        .as_ref()
                        .map(RunModelConfig::node_agent_settings)
                })
                .or_else(|| self.state.config.as_ref().map(Config::node_agent_settings));
            if let Some(settings) = &node_settings {
                execution.metrics = Some(ExecutionMetrics {
                    model: Some(settings.model.clone()),
                    thinking_level: settings.thinking_level.clone(),
                    ..Default::default()
                });
            }
            let state = &self.state.nodes[&node.id];
            // Editing the opening user turn replaces the node task itself; a
            // follow-up edit on a never-started attempt still needs the node
            // task sent first.
            let edited_opening_turn = state.edit_execution_id.as_deref().is_some_and(|anchor_id| {
                let Some(anchor) = self
                    .state
                    .executions
                    .iter()
                    .find(|execution| execution.id == anchor_id)
                else {
                    return false;
                };
                self.state
                    .executions
                    .iter()
                    .find(|execution| {
                        execution.node == anchor.node && execution.session_id == anchor.session_id
                    })
                    .is_some_and(|first| first.id == anchor.id)
            });
            let (instruction_queued, instruction_dispatched) =
                self.instruction_delivery(&node.id, &queued_messages);
            let include_instruction =
                !instruction_queued && (!instruction_dispatched || recover_input);
            let delivered_feedback = state
                .feedback_continuation
                .as_ref()
                .is_some_and(|input| input.delivery_id.is_some())
                && !feedback_undelivered
                && !feedback_rebase;
            let retained_images = if let Some((_, images)) = &retry_input {
                images.clone()
            } else if feedback_rebase || feedback_undelivered {
                state
                    .feedback_continuation
                    .as_ref()
                    .and_then(|input| input.images.clone())
            } else if include_instruction && !delivered_feedback {
                state.instruction_images.clone()
            } else {
                None
            }
            .unwrap_or_default();
            let queued_prompt = NodeState {
                pending_messages: queued_messages,
                ..Default::default()
            }
            .pending_prompt_after_images(retained_images.len());
            let instruction_with_queue = || match &queued_prompt {
                Some((prompt, _)) if !state.instruction.is_empty() && include_instruction => {
                    format!("{}\n\n{prompt}", state.instruction)
                }
                Some((prompt, _)) => prompt.clone(),
                None => state.instruction.clone(),
            };
            let task = if let Some((instruction, _)) = &retry_input {
                match &queued_prompt {
                    // Preserve the initial-task/follow-up layout used before
                    // complete input bindings were recorded.
                    Some((prompt, _)) if failed_before_session => {
                        format!("{instruction}\n{prompt}")
                    }
                    Some((prompt, _)) => format!("{instruction}\n\n{prompt}"),
                    None => instruction.clone(),
                }
            } else if feedback_rebase || feedback_undelivered {
                let notice = state
                    .feedback_continuation
                    .as_ref()
                    .and_then(|input| input.instruction.as_deref())
                    .ok_or("Feedback continuation message is not configured")?;
                let prompt = if let Some((prompt, _)) = &queued_prompt {
                    format!("{notice}\n\n{prompt}")
                } else {
                    notice.to_owned()
                };
                if initial_recovery && feedback_rebase {
                    format!("{}\n\n{prompt}", node.task)
                } else {
                    prompt
                }
            } else if state
                .feedback_continuation
                .as_ref()
                .is_some_and(|input| input.delivery_id.is_some())
                && queued_prompt.is_some()
            {
                // The previous bound turn is already in Pi. Only append the
                // new human turns, not the last feedback notice again.
                queued_prompt.as_ref().unwrap().0.clone()
            } else if fallback_anchor.is_some() || unstarted_followup {
                // The failed follow-up never started; deliver its original
                // instruction to the node's retained session instead.
                instruction_with_queue()
            } else if failed_before_session {
                // The failed attempt never sent anything to Pi, so the retained
                // session slot starts with the node task, followed by the
                // accepted human turn(s).
                let followup = instruction_with_queue();
                if followup.is_empty() {
                    node.task.clone()
                } else if edited_opening_turn {
                    followup
                } else {
                    format!("{}\n{}", node.task, followup)
                }
            } else if let Some((prompt, _)) = &queued_prompt {
                if resume.is_none() || initial_recovery {
                    // A Planner revision may have replaced the original task
                    // and session while these accepted turns were waiting.
                    format!("{}\n\n{prompt}", node.task)
                } else {
                    // Pending feedback/history work is not replaced by the
                    // human-message batch either, including its image payload.
                    instruction_with_queue()
                }
            } else if continuation {
                // The Pi continuation boundary restores the unfinished turn
                // from the existing session; do not resend the original task.
                String::new()
            } else if state.instruction.is_empty() {
                node.task.clone()
            } else if state.human_instruction {
                // A follow-up is its own user request in a fresh execution,
                // not an addendum to the original node task.
                state.instruction.clone()
            } else {
                format!("{}\n{}", node.task, state.instruction)
            };
            let mut images = retained_images;
            images.extend(
                queued_prompt
                    .and_then(|(_, images)| images)
                    .unwrap_or_default(),
            );
            let images = (!images.is_empty()).then_some(images);
            let feedback_source = self
                .state
                .graph
                .edges
                .iter()
                .any(|edge| edge.feedback && edge.from == node.id);
            let history_edit = state.edit_execution_id.is_some();
            // No environment binding can consume historical layout evidence in
            // source mode. Do not walk/re-resolve private E/L history there.
            let environment_previous = config.environment.as_ref().and_then(|_| {
                self.state
                    .executions
                    .iter()
                    .rev()
                    .filter(|previous| previous.status == "completed")
                    .find(|previous| {
                        previous.result.as_ref().is_some_and(|result| {
                            result.layout.as_deref().is_some_and(|layout| {
                                Self::same_workspace_path(
                                    Path::new(layout),
                                    Path::new(&execution.worktree),
                                )
                            })
                        })
                    })
                    .and_then(|previous| {
                        self.state
                            .nodes
                            .get(&previous.node)
                            .and_then(|node| node.result.as_ref())
                            .filter(|result| {
                                result.layout.as_deref().is_some_and(|layout| {
                                    Self::same_workspace_path(
                                        Path::new(layout),
                                        Path::new(&execution.worktree),
                                    )
                                })
                            })
                            .or(previous.result.as_ref())
                    })
                    .cloned()
            });
            let mut environment_input = None;
            let mut environment_sources = Vec::new();
            let preserve_failed_environment = !history_edit
                && workspace_resume.is_some_and(|previous| {
                    previous.status == "failed"
                        && Self::same_workspace_path(
                            Path::new(&previous.worktree),
                            Path::new(&execution.worktree),
                        )
                        && Path::new(&execution.worktree).is_dir()
                });
            let node_environment = if shared_source {
                None
            } else {
                self.environments()?
            };
            if let Some(store) = node_environment {
                let selected = (|| -> Result<_, String> {
                    if !history_edit
                        && feedback_workspace.is_none()
                        && workspace_resume.is_some_and(|previous| {
                            let path = Path::new(&previous.worktree);
                            let unstarted_slot = self.state.execution_is_preparation_only(previous)
                                && !path.is_dir()
                                && crate::workspace_state::root(path)
                                    .is_ok_and(|state| !state.exists())
                                && crate::workspace::private_git_dir(path).is_none();
                            previous.status == "failed"
                                && !Self::same_workspace_path(path, &resolved_repository)
                                && (!Self::same_workspace_path(
                                    path,
                                    Path::new(&execution.worktree),
                                ) || (!path.is_dir() && !unstarted_slot))
                        })
                    {
                        return Err("Failed partial environment view is missing or cannot be reused; refusing to silently restore old input".into());
                    }
                    let source_resume = workspace_resume.is_some_and(|previous| {
                        Self::same_workspace_path(
                            Path::new(&previous.worktree),
                            &resolved_repository,
                        )
                    });
                    let selected = if let Some(input) = &feedback_workspace {
                        store.load_record_metadata(&input.source_execution_id, "after")?
                    } else if source_resume {
                        self.state
                            .environment_baseline
                            .clone()
                            .ok_or("Environment baseline is missing")?
                    } else if history_edit {
                        resume
                            .and_then(|e| e.input.clone())
                            .ok_or("Historical environment input is unavailable")?
                    } else if let Some(terminal) = shared_terminal {
                        self.state.nodes[&terminal.node]
                            .result
                            .clone()
                            .ok_or("Current terminal composite result is missing")?
                    } else if let Some(previous) = workspace_resume {
                        if preserve_failed_environment {
                            previous.input.clone().map(Ok).unwrap_or_else(|| {
                                store.load_record_metadata(&previous.id, "selected")
                            })?
                        } else {
                            state
                                .result
                                .clone()
                                .or_else(|| previous.result.clone())
                                .or_else(|| previous.input.clone())
                                .map(Ok)
                                .unwrap_or_else(|| {
                                    store.load_record_metadata(&previous.id, "selected")
                                })?
                        }
                    } else if !parent_names.is_empty() {
                        let inputs = parent_names
                            .iter()
                            // Shared-source parents are already in the new
                            // source baseline; they have no private E/L record.
                            .filter(|name| {
                                self.state.nodes[*name]
                                    .head
                                    .as_ref()
                                    .is_some_and(|head| !head.is_empty())
                            })
                            .map(|name| {
                                Ok((
                                    name.clone(),
                                    self.state.nodes[name]
                                        .result
                                        .clone()
                                        .ok_or("Parent composite result is missing")?,
                                ))
                            })
                            .collect::<Result<Vec<_>, String>>()?;
                        environment_sources.extend(inputs.iter().map(|(_, input)| input.clone()));
                        let baseline = self
                            .state
                            .environment_baseline
                            .as_ref()
                            .ok_or("Environment baseline is missing")?;
                        match store.select_for_workspace(
                            &node.id,
                            &inputs,
                            &execution.worktree,
                            baseline,
                            environment_previous.as_ref(),
                        ) {
                            Ok(selected) => selected,
                            Err(error) => return Err(error),
                        }
                    } else {
                        self.state
                            .environment_baseline
                            .clone()
                            .ok_or("Environment was not explicitly initialized at approval")?
                    };
                    if self
                        .state
                        .environment_baseline
                        .as_ref()
                        .is_none_or(|baseline| baseline.domain != selected.domain)
                    {
                        return Err(
                            "Selected composite input differs from the frozen native domain".into(),
                        );
                    }
                    let mut selected = selected;
                    store.validate_result_metadata(&selected)?;
                    if config
                        .environment
                        .as_ref()
                        .is_some_and(|policy| policy.best_effort)
                        && !preserve_failed_environment
                        && !history_edit
                        && feedback_workspace
                            .as_ref()
                            .is_none_or(|input| !input.additional_sources.is_empty())
                        && store.requires_fixed_layout(&selected.launch_ref)?
                        && selected.layout.as_ref().is_some_and(|path| {
                            !Self::same_workspace_path(
                                Path::new(path),
                                Path::new(&execution.worktree),
                            )
                        })
                    {
                        environment_sources.push(selected.clone());
                        selected = store.select_for_workspace(
                            &node.id,
                            &[(node.id.clone(), selected)],
                            &execution.worktree,
                            self.state
                                .environment_baseline
                                .as_ref()
                                .ok_or("Environment baseline is missing")?,
                            environment_previous.as_ref(),
                        )?;
                    }
                    if store.requires_fixed_layout(&selected.launch_ref)?
                        && selected.layout.as_ref().is_some_and(|path| {
                            !Self::same_workspace_path(
                                Path::new(path),
                                Path::new(&execution.worktree),
                            )
                        })
                    {
                        return Err("Workspace composition blocked: fixed environment cannot move to another physical slot; no silent path repair/serialization".into());
                    }
                    store.record_selected(&execution.id, &execution.before, &selected)?;
                    Ok(selected)
                })();
                match selected {
                    Ok(input) => {
                        environment_input = Some(input);
                    }
                    Err(error) => {
                        self.emit(EventKind::Blocked {
                            node: node.id.clone(),
                            error,
                        })?;
                        continue;
                    }
                }
            }
            if config
                .environment
                .as_ref()
                .is_some_and(|policy| policy.best_effort)
            {
                // An idle slot may retain a custom managed prefix from an older
                // owner. Keep its exclusion/ownership evidence when resetting it.
                environment_sources.extend(
                    self.state
                        .nodes
                        .values()
                        .filter_map(|state| state.result.as_ref())
                        .filter(|result| {
                            result.layout.as_deref().is_some_and(|layout| {
                                Self::same_workspace_path(
                                    Path::new(layout),
                                    Path::new(&execution.worktree),
                                )
                            })
                        })
                        .cloned(),
                );
            }
            let feedback_delivery_id = (state.feedback_continuation.is_some() && !continuation)
                .then(|| execution.id.clone());
            let mut started = Vec::new();
            if !continuation {
                started.push(EventKind::NodeInputBound {
                    execution_id: execution.id.clone(),
                    instruction: task.clone(),
                    images: images.clone(),
                });
            }
            if feedback_delivery_id.is_some() {
                let mut input = self.state.nodes[&node.id]
                    .feedback_continuation
                    .clone()
                    .expect("feedback continuation");
                // Bind the entire accepted text/image turn and its delivery
                // identity atomically with Started. A failed fork retries that
                // exact payload, including any newly claimed human messages.
                input.instruction = Some(task.clone());
                input.images = images.clone();
                input.delivery_id = feedback_delivery_id.clone();
                started.push(EventKind::FeedbackContinuationQueued {
                    node: node.id.clone(),
                    continuation: input,
                });
            }
            started.push(EventKind::Started {
                execution: execution.clone(),
                message_sequences: Some(message_sequences),
                // A from-zero execution starts a new Pi session: prior attempts
                // of this node belong to a dead conversation lineage.
                fresh_restart: session_fork.is_none() && resume_execution_id.is_none(),
            });
            self.emit_outputs(started)?;
            if config
                .environment
                .as_ref()
                .is_some_and(|policy| policy.best_effort)
            {
                environment_sources.extend(environment_previous.iter().cloned());
            }
            let mut seen_environments = BTreeSet::new();
            environment_sources.retain(|source| {
                seen_environments
                    .insert((source.environment_ref.clone(), source.launch_ref.clone()))
            });
            let previous_environment_launch = if history_edit {
                self.state
                    .nodes
                    .get(&execution.node)
                    .and_then(|node| node.result.as_ref())
                    .filter(|result| {
                        result.layout.as_deref().is_some_and(|layout| {
                            Self::same_workspace_path(
                                Path::new(layout),
                                Path::new(&execution.worktree),
                            )
                        })
                    })
                    .map(|result| result.launch_ref.clone())
            } else {
                None
            };
            let mut node_config = config.clone();
            if let Some(settings) = node_settings {
                node_config.role_models.insert("nodeAgent".into(), settings);
            }
            jobs.push(Job {
                execution,
                batch_workspaces,
                agent_kind: if self.is_serial() {
                    engine::AgentKind::Serial
                } else {
                    engine::AgentKind::Node
                },
                run_id: self.state.run_id.clone(),
                parent_heads,
                config: node_config,
                task,
                images,
                resume_execution_id,
                session_fork,
                feedback_repair_retry: feedback_workspace.as_ref().is_some_and(|input| {
                    input.additional_sources.is_empty()
                        && self.state.executions.iter().any(|previous| {
                            previous.node == node.id
                                && previous.status == "failed"
                                && Self::same_workspace_path(
                                    Path::new(&previous.worktree),
                                    Path::new(&input.worktree),
                                )
                        })
                }),
                feedback_workspace,
                inherit_workspace,
                preserved_workspace,
                copy_from_workspace,
                history_edit,
                feedback_source,
                feedback_delivery_id,
                materialize_source: materialize_source && !source_direct_run,
                source_direct: source_direct_run,
                expected_source_head: source_head,
                environment_input,
                environment_sources,
                environment_previous,
                previous_environment_launch,
                preserve_failed_environment,
                continuation,
                initial_recovery,
            });
        }
        if allow_publication
            && !publishing
            && pending_sources.is_empty()
            && self.state.pending_feedback.is_empty()
            && jobs.is_empty()
            && !self.active()
            && !matches!(self.state.phase.as_str(), "completed" | "needs_attention")
        {
            // A source-direct follow-up settles the Run instead of publishing:
            // the user's directory already holds the result.
            if self.state.phase != "followup"
                && !self.is_serial()
                && !batch_workspaces
                && self
                    .state
                    .nodes
                    .values()
                    .all(|node| node.status == "completed")
            {
                let terminal_names: Vec<String> = if let Some(plan) = &self.state.plan {
                    if !plan.terminals.is_empty() {
                        plan.terminals.clone()
                    } else {
                        self.state
                            .graph
                            .nodes
                            .iter()
                            .map(|node| node.id.clone())
                            .collect()
                    }
                } else {
                    let dependencies: Vec<_> = self
                        .state
                        .graph
                        .edges
                        .iter()
                        .filter(|edge| !edge.feedback)
                        .collect();
                    let terms: Vec<_> = self
                        .state
                        .graph
                        .nodes
                        .iter()
                        .filter(|node| !dependencies.iter().any(|edge| edge.from == node.id))
                        .map(|node| node.id.clone())
                        .collect();
                    if terms.is_empty() {
                        self.state
                            .graph
                            .nodes
                            .iter()
                            .map(|node| node.id.clone())
                            .collect()
                    } else {
                        terms
                    }
                };
                let heads = terminal_names
                    .iter()
                    .map(|name| {
                        self.state.nodes[name]
                            .head
                            .clone()
                            .ok_or("Completed node has no snapshot")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                // Terminal results that a completed publication already merged
                // do not need another publication pass: a resumed Run, a stopped
                // post-task review or a later Planner revision replays this
                // settle decision for unchanged work, while the published
                // snapshot's Git objects may already be reclaimed. Delivered
                // heads are dropped from the request, so new work still
                // publishes and an all-delivered graph settles instead of
                // failing a redundant merge forever.
                let heads: Vec<_> = heads.into_iter().filter(|head| !head.is_empty()).collect();
                let heads = if self.state.published_head.is_some() {
                    Self::undelivered_heads(&self.state.published_heads, &heads)
                } else {
                    heads
                };
                if heads.is_empty() {
                    self.emit(EventKind::Settled)?;
                } else {
                    let repository = resolve_repository(&self.root, &config)?;
                    let repository = crate::path_identity::actual_path(&repository)
                        .or_else(|_| repository.canonicalize().map_err(|e| e.to_string()))?
                        .to_string_lossy()
                        .into();
                    self.emit(EventKind::PublicationStarted { repository, heads })?;
                }
            } else {
                self.emit(EventKind::Settled)?;
            }
        }
        Ok(())
    }

    #[cfg(not(feature = "fixture"))]
    pub fn warm_completed_serial_node(&self) {
        #[cfg(not(test))]
        {
            if !self.is_serial()
                || self.state.paused
                || self.state.stop_requested
                || self
                    .state
                    .nodes
                    .get("task")
                    .is_none_or(|node| node.status != "completed")
            {
                return;
            }
            let Some(execution) = self
                .state
                .executions
                .iter()
                .rev()
                .find(|item| item.node == "task" && item.status == "completed")
            else {
                return;
            };
            let Some(origin) = self
                .state
                .executions
                .iter()
                .find(|item| item.node == "task" && item.session_id == execution.session_id)
            else {
                return;
            };
            if let Some(config) = self.state.effective_config() {
                engine::warm_node(
                    config,
                    PathBuf::from(&execution.worktree),
                    self.root.join("sessions").join(&origin.id),
                    execution.session_id.clone(),
                );
            }
        }
    }

    pub fn parents(&self, node: &str) -> Vec<String> {
        self.state
            .graph
            .edges
            .iter()
            .filter(|edge| !edge.feedback && edge.to == node)
            .map(|edge| edge.from.clone())
            .collect()
    }

    pub(super) fn latest_node_execution(&self, node: &str) -> Option<&Execution> {
        self.state.executions.iter().rev().find(|execution| {
            execution.node == node
                && execution.status == "completed"
                && execution.completed_at.is_some()
                && !self.state.superseded_execution_ids.contains(&execution.id)
        })
    }

    pub(super) fn dependency_ancestors(&self, node: &str) -> BTreeSet<String> {
        Self::dependency_ancestors_in(&self.state.graph, node)
    }

    pub(super) fn dependency_ancestors_in(graph: &Graph, node: &str) -> BTreeSet<String> {
        let mut result = BTreeSet::new();
        let mut pending = vec![node.to_owned()];
        while let Some(current) = pending.pop() {
            if !result.insert(current.clone()) {
                continue;
            }
            pending.extend(graph.edges.iter().filter(|e| !e.feedback && e.to == current).map(|e| e.from.clone()));
        }
        result
    }

    fn has_single_consumer(&self, node: &str) -> bool {
        self.state
            .graph
            .edges
            .iter()
            .filter(|edge| !edge.feedback && edge.from == node)
            .count()
            == 1
    }

    pub(super) fn terminal_workspace_for(&self, node: &str) -> Option<&Execution> {
        let terminal_nodes = self.state.graph.nodes.iter().filter(|candidate| {
            !self
                .state
                .graph
                .edges
                .iter()
                .any(|edge| !edge.feedback && edge.from == candidate.id)
        });
        let executions: Vec<_> = terminal_nodes
            .filter_map(|candidate| self.latest_node_execution(&candidate.id))
            .filter(|execution| execution.workspace_lineage.iter().any(|name| name == node))
            .collect();
        if executions.is_empty() {
            return None;
        }
        let path = &executions[0].worktree;
        if executions.iter().any(|execution| {
            !Self::same_workspace_path(Path::new(&execution.worktree), Path::new(path))
        }) {
            return None;
        }
        executions
            .into_iter()
            .max_by_key(|execution| execution.completed_at.unwrap_or(execution.started_at))
    }

    pub fn finish(
        &mut self,
        execution: &Execution,
        result: Result<(String, String), String>,
    ) -> Result<Option<(String, String)>, String> {
        let (outcome, reclaim) = self.finish_deferring_slot_reclaim(execution, result)?;
        if let Some(plan) = reclaim {
            if let Err(error) = plan.execute() {
                eprintln!("Cannot reclaim retired node workspaces: {error}");
            }
        }
        Ok(outcome)
    }

    pub(crate) fn finish_deferring_slot_reclaim(
        &mut self,
        execution: &Execution,
        result: Result<(String, String), String>,
    ) -> Result<(Option<(String, String)>, Option<SlotReclaimPlan>), String> {
        crate::process_control::clear_owner_stop(&crate::process_control::execution_owner(
            &self.state.run_id,
            &execution.node,
            &execution.id,
        ));
        // A worker may return success concurrently with the user's pause. The
        // persisted request wins; never publish or send feedback from that turn.
        let result = if self.state.execution_stop_requests.contains(&execution.id) {
            Err("用户已暂停本次执行；点击继续可恢复未完成的会话。".to_string())
        } else {
            result
        };
        match result {
            Ok((head, output)) => {
                let mut composite = None;
                let node_environment = if self.shared_source_workspace() {
                    None
                } else {
                    self.environments()?
                };
                if let Some(store) = node_environment {
                    let evidence = (|| {
                        let input = store.load_record_metadata(&execution.id, "before")?;
                        let result = store.load_record_metadata(&execution.id, "after")?;
                        if input.domain != result.domain
                            || self
                                .state
                                .environment_baseline
                                .as_ref()
                                .is_none_or(|baseline| baseline.domain != result.domain)
                        {
                            return Err("Completion composite evidence differs from the frozen native domain".into());
                        }
                        if input.code_ref
                            != self
                                .state
                                .executions
                                .iter()
                                .find(|e| e.id == execution.id)
                                .ok_or("Missing live execution")?
                                .before
                            || result.code_ref != head
                        {
                            return Err(
                                "Composite evidence does not match actual execution code".into()
                            );
                        }
                        Ok((input, result))
                    })();
                    match evidence {
                        Ok(records) => composite = Some(records),
                        Err(error) => {
                            return self.finish_deferring_slot_reclaim(execution, Err(error))
                        }
                    }
                }
                let feedback_source = self
                    .state
                    .graph
                    .edges
                    .iter()
                    .any(|edge| edge.feedback && edge.from == execution.node);
                if feedback_source {
                    if let Err(error) = engine::feedback(&output) {
                        self.emit(EventKind::Failed {
                            node: execution.node.clone(),
                            execution_id: Some(execution.id.clone()),
                            error,
                            output_bytes: 0,
                            metrics: None,
                        })?;
                        self.sync_failed_node_models(Some(std::slice::from_ref(&execution.node)))?;
                        return Ok((None, None));
                    }
                }
                // The driver has already awaited the writer's Flush. Commit
                // the tail with completion and feedback under this runtime lock,
                // without another writer ACK or a separate output transaction.
                let prefix = "\n── Final response ──\n";
                let tail = format!("{prefix}{output}\n");
                let live = self
                    .state
                    .executions
                    .iter()
                    .find(|item| item.id == execution.id)
                    .ok_or("Execution not found")?;
                let previous_bytes = live.output_bytes.max(live.output.len());
                let output_offset = previous_bytes + prefix.len();
                let output_bytes = previous_bytes + tail.len();
                // A restored projection retains byte counts, not its live log
                // prefix. Read that prefix only on recovery, as for failures;
                // partial metrics must never become a durable successful result.
                let recovered;
                let transcript = if live.output.len() != previous_bytes {
                    recovered = self
                        .store
                        .execution_log_page(&self.state.run_id, &execution.id, 0, usize::MAX)?
                        .content;
                    if recovered.len() != previous_bytes {
                        return Err(format!(
                            "Completion log for {} has {} bytes; expected {previous_bytes}; refusing incomplete terminal evidence",
                            execution.id, recovered.len(),
                        ));
                    }
                    &recovered
                } else {
                    &live.output
                };
                // The tail starts on a new line, so parse both borrowed parts
                // without copying the full transcript or mutating live state.
                let metrics = Some(parse_execution_metric_lines(
                    transcript.lines().chain(tail.lines()),
                    live.started_at,
                    now(),
                ));
                let mut terminal = vec![EventKind::Output {
                    execution_id: execution.id.clone(),
                    text: tail,
                }];
                if let Some((input, result)) = composite {
                    if live.input.is_none() {
                        terminal.push(EventKind::ExecutionInputRecorded {
                            execution_id: execution.id.clone(),
                            input,
                        });
                    }
                    terminal.push(EventKind::ExecutionResultRecorded {
                        execution_id: execution.id.clone(),
                        result,
                    });
                }
                terminal.push(EventKind::Finished {
                    execution_id: execution.id.clone(),
                    head: head.clone(),
                    output: String::new(),
                    output_bytes,
                    metrics,
                });
                if let Some(edge) = self
                    .state
                    .graph
                    .edges
                    .iter()
                    .find(|edge| edge.feedback && edge.from == execution.node)
                {
                    let target = &self.state.nodes[&edge.to];
                    terminal.push(EventKind::FeedbackQueued {
                        feedback: PendingFeedback {
                            execution_id: execution.id.clone(),
                            from: edge.from.clone(),
                            to: edge.to.clone(),
                            source_head: head.clone(),
                            target_head: if execution.workspace_lineage.contains(&edge.to) {
                                Some(head.clone())
                            } else {
                                target.head.clone()
                            },
                            target_revision: target.revision,
                            target_execution_id: self
                                .reviewed_execution(&execution.id, &edge.to)
                                .map(|target| target.id.clone()),
                            accepted: !engine::feedback(&output)?,
                            output_offset,
                            output_bytes: output.len(),
                        },
                    });
                }
                // Tail bytes, completion and the pending verdict either all
                // commit or all roll back, including their projection/cursors.
                self.emit_outputs(terminal)?;
                let reclaim = match self.plan_reclaim_workspace_slots(execution) {
                    Ok(plan) => plan,
                    Err(error) => {
                        eprintln!("Cannot reclaim retired node workspaces: {error}");
                        None
                    }
                };
                #[cfg(not(feature = "fixture"))]
                self.warm_completed_serial_node();
                if let Some(exec) = self
                    .state
                    .executions
                    .iter()
                    .chain(&self.state.mergers)
                    .find(|item| item.id == execution.id)
                {
                    if let Some(m) = &exec.metrics {
                        eprintln!(
                            "[Pi^n] [Execution] Node '{}' finished in {:.2}s (head: {}, tokens: in={}, out={}, tools: {}, errors: {})",
                            exec.node, m.duration_seconds, head, m.usage.input, m.usage.output, m.tools, m.tool_errors
                        );
                    } else {
                        eprintln!(
                            "[Pi^n] [Execution] Node '{}' finished (head: {})",
                            exec.node, head
                        );
                    }
                }
                Ok((
                    if feedback_source {
                        Some((execution.node.clone(), output))
                    } else {
                        None
                    },
                    reclaim,
                ))
            }
            Err(error) => {
                // Stop kills Pi's process tree; its nonzero exit code is a
                // consequence of the user's action, not a model failure.
                let error = if self.state.stop_requested
                    && !self.state.execution_stop_requests.contains(&execution.id)
                {
                    "用户已停止本次执行；可以修改消息或重新运行。".to_string()
                } else {
                    error
                };
                eprintln!(
                    "[Pi^n] [Execution] Node '{}' failed: {error}",
                    execution.node
                );
                self.emit(EventKind::Failed {
                    node: execution.node.clone(),
                    execution_id: Some(execution.id.clone()),
                    error: error.clone(),
                    output_bytes: 0,
                    metrics: None,
                })?;
                if error.contains("Workspace composition blocked")
                    || error.contains("Workspace composition failed")
                    || error.contains("Merger:")
                {
                    self.emit(EventKind::Blocked {
                        node: execution.node.clone(),
                        error,
                    })?;
                }
                self.sync_failed_node_models(Some(std::slice::from_ref(&execution.node)))?;
                Ok((None, None))
            }
        }
    }
}

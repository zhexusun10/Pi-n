//! Runtime execution operations.
use super::input::InputSource;
use super::plan::{InputPlan, WorkspacePlan};
use super::*;
use crate::compiler::DependencyIndex;

mod admission;
mod dag;
mod retry;
use admission::{Admission, Environment, Location, Recovery, Request, Session, Workspace};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DispatchTarget {
    Serial,
    SharedSource,
    Private,
}

/// Frozen inputs for one admission pass. Per-node choices still observe slots
/// reserved by the preceding Started transactions in this batch.
struct DispatchBatch {
    ready: Vec<Node>,
    slots: usize,
    dependencies: BTreeMap<String, Vec<String>>,
    undelivered_feedback_turns: BTreeSet<String>,
    resolved_repository: PathBuf,
    target: DispatchTarget,
    planned_private: Option<BTreeSet<String>>,
    budget: Option<disk::Budget>,
}

impl Runtime {
    pub fn jobs(&mut self) -> Result<Vec<Job>, String> {
        self.jobs_with_publication(true)
    }

    /// Keep only undelivered inputs from this write-back. Re-merging a
    /// published head can fail once its internal objects have been reclaimed.
    pub(super) fn undelivered_heads(published: &[String], heads: &[String]) -> Vec<String> {
        heads
            .iter()
            .filter(|head| !published.contains(head))
            .cloned()
            .collect()
    }

    /// Synchronous callers can defer publication and settlement independently
    /// of the driver's narrower live-Planner dispatch policy.
    pub fn jobs_with_publication(&mut self, allow_publication: bool) -> Result<Vec<Job>, String> {
        self.jobs_with_pending_feedback(allow_publication, &[])
    }

    pub(crate) fn jobs_with_pending_feedback(
        &mut self,
        allow_publication: bool,
        pending_sources: &[&str],
    ) -> Result<Vec<Job>, String> {
        let mut jobs = Vec::new();
        let mode = if allow_publication && pending_sources.is_empty() {
            DispatchMode::Normal
        } else {
            DispatchMode::DeferPublication
        };
        if let Err(error) = self.collect_jobs(mode, pending_sources, &mut jobs) {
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
        mode: DispatchMode,
        pending_sources: &[&str],
        jobs: &mut Vec<Job>,
    ) -> Result<(), String> {
        self.collect_dispatch(mode, pending_sources, jobs, None, None)
            .map(|_| ())
    }

    fn scheduling_decision(
        &mut self,
        pending_sources: &[&str],
    ) -> Result<scheduler::Decision, String> {
        let decision_start = std::time::Instant::now();
        let children = DependencyIndex::children(&self.state.graph);
        let busy_feedback = self.busy_feedback_nodes(&children, pending_sources);
        let mut decision = scheduler::decide(
            &self.state,
            &children,
            &busy_feedback,
            self.state
                .config
                .as_ref()
                .ok_or("Missing config")?
                .max_parallel,
            self.is_serial(),
        );
        if trace_enabled() {
            eprintln!(
                "[Pi^n] [Scheduler] decision_us={} ready={} slots={available}",
                decision_start.elapsed().as_micros(),
                decision.ready.len(),
                available = decision.slots
            );
        }
        self.emit_outputs(
            decision
                .blocked
                .drain(..)
                .map(|node| EventKind::Blocked {
                    node,
                    error: ExecutionFailure::upstream_blocked(),
                })
                .collect(),
        )?;
        Ok(decision)
    }

    /// True asks the driver to rerank after launching jobs or a new capture
    /// with independent, already sealed peers.
    pub(crate) fn collect_dispatch(
        &mut self,
        mode: DispatchMode,
        pending_sources: &[&str],
        jobs: &mut Vec<Job>,
        baselines: Option<&mut crate::file_changes::DeferredBaselines>,
        preflight: Option<&mut BatchPreflight>,
    ) -> Result<bool, String> {
        let dag = self.batch_workspaces() && self.state.planner_workspaces();
        let current_batch_only = mode == DispatchMode::CurrentPrivateBatch;
        let publishing = matches!(self.state.phase.as_str(), "publishing" | "merging");
        if current_batch_only
            && ((!dag && self.state.private_batch.is_empty())
                || !self.state.scheduling_in_progress()
                || self.state.stop_requested)
        {
            return Ok(false);
        }
        if !self.state.approved
            || self.result_writer_active()
            || self.state.paused
            || (publishing && self.state.stop_requested)
            || matches!(
                self.state.phase.as_str(),
                "publication_failed" | "completed"
            )
        {
            return Ok(false);
        }
        self.require_current_file_contract()?;
        if !publishing || dag {
            self.drain_feedback()?;
        }
        if dag {
            return self.dispatch_dag(mode, pending_sources, jobs, baselines, preflight);
        }
        if !publishing {
            self.restore_private_batch()?;
        }
        if current_batch_only {
            // Restoring a no-op batch may have removed it. Never cross into
            // another layer or publish work a provisional edit would discard.
            if self.state.private_batch.is_empty()
                || self.state.preview_graph.as_ref().is_some_and(|draft| {
                    let affected = self.revision_affected(draft);
                    self.state
                        .private_batch
                        .iter()
                        .any(|id| affected.contains(id))
                })
            {
                return Ok(false);
            }
        }
        let batch_workspaces = self.batch_workspaces();
        // Workspace preparation gates private handoff/switching, but shared
        // source workers may fill free slots as soon as dependencies resolve.
        let config = self.state.config.as_ref().ok_or("Missing config")?;
        // Adaptive preparation validates source only when dispatch/handoff is
        // possible. Do not abandon active workers over an idle admission check.
        // Direct validates before scheduling. Both modes revalidate in the worker.
        let resolved_repository = if self.is_serial() {
            Some(resolve_repository(&self.root, config)?)
        } else {
            None
        };
        let decision = self.scheduling_decision(pending_sources)?;
        let mut inline = BatchPreflight::inline();
        let slot = preflight.unwrap_or(&mut inline);

        // Serial and unannotated historical graphs keep their recorded policy.
        let scheduler::Decision {
            parents: dependencies,
            mut ready,
            slots: available,
            ..
        } = decision;
        if publishing {
            ready.retain(|node| self.private_continuation_during_publication(&node.id));
        } else if current_batch_only {
            ready.retain(|node| self.state.private_batch.contains(&node.id));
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
        // A private batch has first claim on slots, then ready descendants
        // can use spare capacity without exposing any results in source.
        if !publishing && batch_workspaces {
            if !self.state.private_batch.is_empty() {
                let pipeline = available > 0 && self.can_pipeline_private(mode);
                // An unfinished batch cannot deliver yet. Keep admitting
                // independent branches from completed private inputs.
                let allow_forks_and_joins = self
                    .state
                    .config
                    .as_ref()
                    .is_some_and(Config::strict_isolation_enabled)
                    || self.state.private_batch.iter().any(|id| {
                        self.state.nodes[id].status != "completed"
                    });
                ready.retain(|node| {
                    self.state.private_batch.contains(&node.id)
                        || self.retained_private_continuation(&node.id).is_some()
                        || (pipeline
                            && dependencies.get(&node.id).is_some_and(|parents| {
                                let linear = matches!(parents.as_slice(),
                                    [parent] if self.has_single_consumer(parent));
                                (linear || allow_forks_and_joins)
                                    && self.private_pipeline_candidate(&node.id, parents)
                            }))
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
        scheduler::prioritize(&self.state, &mut ready, available);
        // In an existing private batch, an expensive fork can head the queue
        // while a later node could take over its parent's directory for free.
        // Keep ordinary alternatives for disk backfill only. Never widen the
        // mode decision, source recovery or the set of pending turn inputs.
        let alternatives = if available > 0
            && ready.len() > available
            && !self.state.private_batch.is_empty()
            && self.can_pipeline_private(mode)
            && self.retained_private_continuation(&ready[0].id).is_none()
        {
            ready.drain(available..).filter(|node| {
                let state = &self.state.nodes[&node.id];
                state.status == "waiting"
                    && !state.continuation
                    && !state.human_instruction
                    && state.feedback_continuation.is_none()
                    && state.feedback_workspace.is_none()
                    && state.edit_execution_id.is_none()
            }).collect()
        } else {
            ready.truncate(available);
            Vec::new()
        };
        let undelivered_feedback_turns = match self.prepare_feedback_continuations(&ready) {
            Ok(pending) => pending,
            // The driver owns live completion channels. Do not unwind it over
            // an admission error before unrelated workers have been settled.
            Err(_) if self.active() => return Ok(false),
            Err(error) => return Err(error),
        };
        let resolved_repository = match resolved_repository {
            Some(repository) => repository,
            None => {
                let Some(repository) = self.prepare_execution_batch(&ready, &alternatives, mode, slot)? else {
                    return Ok(false);
                };
                // A later node may fail admission after the batch committed.
                // Preserve its durable baseline even on a partial dispatch.
                slot.confirm_baseline(&self.state);
                repository
            }
        };
        let config = self.state.effective_config().ok_or("Missing config")?;
        let target = if self.is_serial() {
            DispatchTarget::Serial
        } else if !publishing && self.shared_source_workspace() {
            DispatchTarget::SharedSource
        } else {
            DispatchTarget::Private
        };
        // Only budget after selecting the full private cohort. Truncating the
        // ready group earlier could silently turn a wide batch into shared work.
        let budget = slot.budget.take();
        if budget.as_ref().is_some_and(|budget| budget.limited) {
            // A slot-capped queue is already ranked. Otherwise disk space
            // introduces contention even though there are enough workers.
            if alternatives.is_empty() {
                scheduler::prioritize(&self.state, &mut ready, 1);
            } else {
                ready.extend(alternatives);
            }
        }
        let batch = DispatchBatch {
            ready,
            slots: available,
            dependencies,
            undelivered_feedback_turns,
            resolved_repository,
            target,
            planned_private: None,
            budget,
        };
        self.bind_dispatch_batch(batch, &config, jobs, baselines, false)?;
        if !self.state.paused
            && mode == DispatchMode::Normal
            && !publishing
            && pending_sources.is_empty()
            && self.state.pending_feedback.is_empty()
            && jobs.is_empty()
            && !self.active()
            && !matches!(self.state.phase.as_str(), "completed" | "needs_attention")
        {
            // A private batch can drain just as every optional downstream
            // admission is declined (e.g. a fixed environment layout). Run
            // the usual delivery checks before retrying from a new batch.
            if !self.state.private_batch.is_empty()
                && self
                    .prepare_execution_batch(&[], &[], mode, &mut BatchPreflight::inline())?
                    .is_none()
            {
                return Ok(false);
            }
            // Source edits are already delivered. Private admission returns
            // early until its handoff completes; never publish terminals twice.
            self.emit(EventKind::Settled)?;
        }
        Ok(false)
    }

    /// Returns whether admission durably blocked a candidate. Busy workspaces
    /// and temporary disk limits are not progress and must not trigger a spin.
    fn bind_dispatch_batch(
        &mut self,
        batch: DispatchBatch,
        config: &Config,
        jobs: &mut Vec<Job>,
        mut baselines: Option<&mut crate::file_changes::DeferredBaselines>,
        other_preflight: bool,
    ) -> Result<bool, String> {
        let mut blocked = false;
        let DispatchBatch {
            ready,
            mut slots,
            mut dependencies,
            undelivered_feedback_turns,
            resolved_repository,
            target,
            planned_private,
            mut budget,
        } = batch;
        let mut deferred: Option<disk::Shortage> = None;
        let batch_workspaces = target != DispatchTarget::Serial;
        // Keep the private environment in Run history, not in source jobs.
        let mut source_config = config.clone();
        source_config.environment = None;
        let serial_followup = !batch_workspaces
            && (self.state.phase == "followup"
                || self.state.nodes.values().any(|node| {
                    node.pending_messages
                        .first()
                        .is_some_and(|message| message.source_direct)
                }));
        // DAG jobs bind a sealed snapshot before admission. Only legacy
        // private groups materialize their source in the worker.
        let materialize_source = planned_private.is_none()
            && target == DispatchTarget::Private
            && (self.latest_source_head().is_empty() || !workspace::is_standard_git(&resolved_repository))
            && self.job_source_is_fresh(&resolved_repository)?;
        for node in ready {
            if slots == 0 {
                break;
            }
            let target = match &planned_private {
                Some(ids) if ids.contains(&node.id) => DispatchTarget::Private,
                Some(_) => DispatchTarget::SharedSource,
                None => target,
            };
            let shared = target == DispatchTarget::SharedSource;
            let source_direct_run = shared || serial_followup
                || (!batch_workspaces
                    && self.state.nodes[&node.id].continuation
                    && self.state.nodes[&node.id].source_direct_recovery);
            let joining = planned_private.is_none()
                && target == DispatchTarget::Private
                && !self.state.private_batch.is_empty()
                && !self.state.private_batch.contains(&node.id)
                && self.retained_private_continuation(&node.id).is_none();
            let parents = dependencies.remove(&node.id).unwrap_or_default();
            let pipelined = if planned_private.is_some() {
                !shared && self.has_private_input(&parents)
            } else {
                joining || self.state.private_pipeline.contains(&node.id)
            };
            let request = Request {
                node: &node,
                pipelined,
                config: if shared { &source_config } else { config },
                target,
                budget: budget.as_ref().filter(|_| !shared),
                repository: &resolved_repository,
                parents,
                feedback_undelivered: undelivered_feedback_turns.contains(&node.id),
                source_direct: source_direct_run,
                materialize_source,
            };
            match self.plan_admission(request)? {
                Admission::Busy => continue,
                // A fixed native environment may require the next shared
                // dispatch. Optional overlap must not turn that into failure.
                Admission::Blocked(_) if joining => continue,
                Admission::Blocked(error) => {
                    self.emit(EventKind::Blocked {
                        node: node.id,
                        error: error.into(),
                    })?;
                    blocked = true;
                }
                Admission::Ready { mut events, mut job } => {
                    let permit = if let Some(budget) = budget.as_mut().filter(|_| !shared) {
                        match budget.claim(&job) {
                            Ok(permit) => permit,
                            Err(shortage) => {
                                // A smaller copy or an in-place recovery can
                                // still fit. Report the least space needed.
                                if deferred.as_ref().is_none_or(|old| shortage.required < old.required) {
                                    deferred = Some(shortage);
                                }
                                continue;
                            }
                        }
                    } else {
                        None
                    };
                    if joining {
                        // Reserve delivery in the same transaction as Started,
                        // never for a busy slot or an uncommitted dispatch suffix.
                        events.insert(
                            0,
                            EventKind::PrivateBatchExtended {
                                nodes: vec![node.id.clone()],
                            },
                        );
                    }
                    self.commit_batch(events, baselines.as_deref_mut())?;
                    if let Some(permit) = permit {
                        job.checkout_ticket = Some(permit.ticket());
                        self.disk_permits.insert(job.execution.id.clone(), permit);
                    }
                    jobs.push(*job);
                    slots -= 1;
                }
            }
        }
        if let Some(shortage) = deferred {
            if jobs.is_empty() && !self.active() && !other_preflight {
                self.emit(shortage.event())?;
            }
        }
        Ok(blocked)
    }

    fn select_recovery(&self, request: &Request<'_>) -> Result<Recovery<'_>, String> {
        let node = request.node;
        let target = request.target;
        let feedback_undelivered = request.feedback_undelivered;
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
                        && anchor.map_or_else(
                            || !self.state.superseded_execution_ids.contains(&execution.id),
                            |id| execution.id == id,
                        )
                })
                .ok_or("No previous node session to continue")?;
            if let Some(input) = self.state.nodes[&node.id]
                .feedback_workspace
                .as_ref()
                .filter(|_| self.node_session_missing(previous))
            {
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
        // A user pause only splits one logical attempt into separate
        // execution records. Capture this before preparation recovery can
        // turn continuation into an initial launch without a Pi session.
        let continued_attempt = resume
            .filter(|previous| {
                continuation && self.state.execution_stop_requests.contains(&previous.id)
            })
            .map(|previous| previous.attempt);
        let repaired_merger = (target == DispatchTarget::Private)
            .then(|| self.repaired_node_merger(&node.id))
            .flatten();
        let retry::RetryEvidence {
            fallback_anchor,
            unstarted_bound_input,
            failed_before_session,
            initial_recovery,
        } = resume
            .map(|previous| {
                let retry_turn = continuation || pending_followup || repaired_merger.is_some();
                self.retry_evidence(request, previous, continuation, retry_turn)
            })
            .unwrap_or_default();
        let unstarted_followup = feedback_undelivered || unstarted_bound_input;
        // Feedback descendants have their own Pi delivery boundary. Other
        // unstarted turns recover the complete dispatch, including feedback
        // target instructions, edits and every already-claimed user input.
        let recover_input = (initial_recovery || fallback_anchor.is_some() || unstarted_followup)
            && !feedback_rebase
            && self.state.nodes[&node.id].feedback_continuation.is_none()
            && self.state.nodes[&node.id].edit_execution_id.is_none();
        let input_previous = recover_input
            .then(|| self.state.latest_attempt(&node.id))
            .flatten()
            .filter(|execution| matches!(execution.status.as_str(), "failed" | "resolved"));
        let retry_input = input_previous.and_then(|previous| self.bound_node_input(previous));
        if input_previous.is_some() && retry_input.is_none() {
            return Err("Missing durable node input binding; cannot recover this attempt".into());
        }
        let input_mode = if initial_recovery {
            InputPlan::RecoverInitial
        } else if continuation
            && fallback_anchor.is_none()
            && !unstarted_followup
            && self.state.nodes[&node.id].pending_messages.is_empty()
        {
            InputPlan::Continue
        } else {
            InputPlan::Prompt
        };
        let source = if let Some((text, images, literal_slash)) = retry_input {
            InputSource::Bound {
                text,
                literal_slash,
                images,
                opening: failed_before_session,
            }
        } else if feedback_rebase || feedback_undelivered {
            InputSource::Feedback {
                rebase: feedback_rebase,
            }
        } else if fallback_anchor.is_some() || unstarted_followup {
            InputSource::UnstartedFollowup
        } else if failed_before_session {
            InputSource::FailedBeforeSession
        } else if resume.is_none() || initial_recovery {
            InputSource::NewSession
        } else {
            InputSource::ExistingSession
        };
        Ok(Recovery {
            resume,
            fallback_anchor,
            repaired_merger,
            continued_attempt,
            feedback_rebase,
            input_mode,
            source,
            recover_input,
        })
    }

    fn assign_workspace(
        &self,
        request: &Request<'_>,
        recovery: &Recovery<'_>,
    ) -> Result<Option<(Location, Workspace<'_>)>, String> {
        let node = request.node;
        let target = request.target;
        let resolved_repository = request.repository;
        let parent_names = &request.parents;
        let batch_workspaces = target != DispatchTarget::Serial;
        let shared_source = target == DispatchTarget::SharedSource;
        let feedback_rebase = recovery.feedback_rebase;
        let repaired_merger = recovery.repaired_merger;
        let workspace_resume = recovery.workspace_resume();
        let mut source_head = if target == DispatchTarget::Private {
            self.latest_source_head().to_owned()
        } else {
            String::new()
        };
        let mut before = if target != DispatchTarget::Private {
            String::new()
        } else {
            self.state.nodes[&node.id]
                .head
                .clone()
                .filter(|head| {
                    !head.is_empty()
                        && (self.state.nodes[&node.id].edit_execution_id.is_some()
                            || !self.state.published_heads.contains(head))
                })
                .unwrap_or_else(|| source_head.clone())
        };
        let preserved_workspace = self.retained_input(request, recovery);
        let mut materialize_source = request.materialize_source;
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
            if let Some(resolved_head) = merger.after.as_deref().filter(|head| !head.is_empty()) {
                before = resolved_head.to_string();
                if source_head.is_empty() {
                    source_head = self.state.publication_base().to_owned();
                }
                materialize_source = false;
            }
        }
        let feedback_workspace = if batch_workspaces {
            None // Graph jobs use sealed input heads, never the sender's live directory.
        } else {
            self.state.nodes[&node.id].feedback_workspace.clone()
        };
        let fresh_path = || self.fresh_workspace_path(&node.id);
        let idle = || match request.budget {
            Some(budget) => budget.idle_for(self, &node.id),
            None => self.idle_workspace_path(),
        };
        let busy = |path: &Path| self.allocation_workspace_reserved(path, Some(&node.id));
        let shared_terminal = (!feedback_rebase && self.state.nodes[&node.id].shared_workspace)
            .then(|| self.terminal_workspace_for(&node.id))
            .flatten()
            .and_then(|terminal| {
                let owner = self.state.workspace_owner(terminal)?;
                if owner.id == terminal.id {
                    return Some(terminal);
                }
                // A prior ancestor follow-up can own the same terminal
                // view now. Use that completed owner's current input,
                // while keeping a later failed occupant reserved.
                (owner.status == "completed"
                    && (owner.node == node.id || owner.workspace_lineage.contains(&terminal.node))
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
        } else if target != DispatchTarget::Private {
            resolved_repository.to_string_lossy().into_owned()
        } else if let Some(merger) = &repaired_merger {
            if parent_names.len() > 1 {
                workspace_lineage.extend(self.dependency_ancestors(&node.id));
            } else if let Some(previous) = self.state.latest_attempt(&node.id) {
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
                .state.workspace_owner(terminal)
                .is_some_and(|owner| owner.id == terminal.id)
                && !self.workspace_reserved(path, Some(&node.id))
            {
                if path.is_dir() {
                    inherit_workspace = self.workspace_has_head(path, &before);
                    terminal.worktree.clone()
                } else if let Some(idle) = idle() {
                    idle.to_string_lossy().into()
                } else {
                    terminal.worktree.clone()
                }
            } else {
                idle().map(|path| path.to_string_lossy().into()).unwrap_or_else(fresh_path)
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
                } else if let Some(idle) = idle() {
                    idle.to_string_lossy().into()
                } else {
                    previous.worktree.clone()
                }
            } else {
                idle().map(|path| path.to_string_lossy().into()).unwrap_or_else(fresh_path)
            }
        } else if request.pipelined
            && (parent_names.len() != 1 || !self.private_pipeline_candidate(&node.id, parent_names))
        {
            // Fresh single-input tasks can use the exclusive parent handoff
            // below. Other pipeline tasks compose their parents' sealed commits.
            idle().map(|path| path.to_string_lossy().into()).unwrap_or_else(fresh_path)
        } else {
            let parent_executions: Vec<_> = parent_names
                .iter()
                .filter_map(|parent| self.latest_node_execution(parent))
                .filter(|execution| {
                    !Self::same_workspace_path(Path::new(&execution.worktree), &resolved_repository)
                })
                .collect();
            let inherited_parent = parent_executions.iter().find(|execution| {
                let path = Path::new(&execution.worktree);
                self.has_single_consumer(&execution.node)
                    && self.state
                        .workspace_owner(execution)
                        .is_some_and(|owner| owner.id == execution.id)
                    && path.is_dir()
                    && !self.workspace_reserved(path, Some(&node.id))
            });
            let available_parent = inherited_parent.or_else(|| {
                parent_executions.iter().find(|execution| {
                    self.has_single_consumer(&execution.node)
                        && self.state
                            .workspace_owner(execution)
                            .is_some_and(|owner| owner.id == execution.id)
                        && !self.workspace_reserved(Path::new(&execution.worktree), Some(&node.id))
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
                } else if parent_executions.len() == 1 && !self.has_single_consumer(&parent.node) {
                    // Fan-out branches must never claim the same parent slot:
                    // allocate each private directory and copy the parent once.
                    fresh_path()
                } else {
                    idle().map(|path| path.to_string_lossy().into())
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
                idle().map(|path| path.to_string_lossy().into()).unwrap_or_else(fresh_path)
            }
        };
        let copy_from_workspace = if batch_workspaces && !Path::new(&worktree).is_dir() {
            if request.pipelined || feedback_workspace.is_some() {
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
        // Even after a merge repair or rework, finishing a pipelined join
        // must never advance a parent's head for its other consumers.
        if request.pipelined || self.state.planner_workspaces() {
            workspace_lineage.clear();
        }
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
            return Ok(None);
        }
        // Validate ownership before recording environment selections or Started.
        // Workers recheck against the physical path in case aliases changed.
        let plan = WorkspacePlan::resolve(
            Path::new(&worktree),
            resolved_repository,
            request.source_direct || target == DispatchTarget::Serial,
            preserved_workspace,
            inherit_workspace && self.state.nodes[&node.id].edit_execution_id.is_none(),
        )?;
        Ok(Some((
            Location {
                worktree,
                before,
                lineage: workspace_lineage.into_iter().collect(),
            },
            Workspace {
                shared_terminal,
                feedback: feedback_workspace,
                plan,
                copy_from: copy_from_workspace,
                materialize: materialize_source,
                source_head,
            },
        )))
    }

    fn bind_execution(
        &self,
        request: &Request<'_>,
        recovery: &Recovery<'_>,
        location: Location,
        workspace: &Workspace<'_>,
    ) -> (Execution, Session, Config) {
        let node = request.node;
        let Location {
            worktree,
            before,
            lineage: workspace_lineage,
        } = location;
        let session = self.bind_session(&node.id, recovery, Path::new(&worktree), workspace);
        let mut execution = Execution {
            id: Uuid::new_v4().to_string(),
            node: node.id.clone(),
            revision: self.state.nodes[&node.id].revision,
            attempt: recovery.continued_attempt.unwrap_or_else(|| {
                self.state
                    .executions
                    .iter()
                    .filter(|execution| execution.node == node.id)
                    .map(|execution| execution.attempt)
                    .max()
                    .unwrap_or(0)
                    + 1
            }),
            session_id: recovery.resume
                .filter(|_| matches!(session, Session::Existing(_)))
                .map(|previous| previous.session_id.clone())
                .unwrap_or_else(|| {
                    #[cfg(not(feature = "fixture"))]
                    if request.target == DispatchTarget::Serial
                        && self.state.executions.is_empty()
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
        let mut node_config = request.config.clone();
        if let Some(settings) = node_settings {
            node_config.role_models.insert("nodeAgent".into(), settings);
        }
        (execution, session, node_config)
    }

    fn select_environment(
        &self,
        request: &Request<'_>,
        execution: &Execution,
        workspace: &Workspace<'_>,
        resume: Option<&Execution>,
        workspace_resume: Option<&Execution>,
        node_environment: Option<crate::environment::Environments>,
    ) -> Result<Environment, String> {
        let node = request.node;
        let config = request.config;
        let state = &self.state.nodes[&node.id];
        let parent_names = &request.parents;
        let shared_terminal = workspace.shared_terminal;
        let feedback_workspace = &workspace.feedback;
        let resolved_repository = request.repository;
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
        if let Some(store) = node_environment {
            if !history_edit
                && feedback_workspace.is_none()
                && workspace_resume.is_some_and(|previous| {
                    let path = Path::new(&previous.worktree);
                    let unstarted_slot = self.state.execution_is_preparation_only(previous)
                        && !path.is_dir()
                        && crate::workspace_state::root(path).is_ok_and(|state| !state.exists())
                        && crate::workspace::private_git_dir(path).is_none();
                    previous.status == "failed"
                        && !Self::same_workspace_path(path, &resolved_repository)
                        && (!Self::same_workspace_path(path, Path::new(&execution.worktree))
                            || (!path.is_dir() && !unstarted_slot))
                })
            {
                return Err("Failed partial environment view is missing or cannot be reused; refusing to silently restore old input".into());
            }
            let source_resume = workspace_resume.is_some_and(|previous| {
                Self::same_workspace_path(Path::new(&previous.worktree), &resolved_repository)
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
                    previous
                        .input
                        .clone()
                        .map(Ok)
                        .unwrap_or_else(|| store.load_record_metadata(&previous.id, "selected"))?
                } else {
                    state
                        .result
                        .clone()
                        .or_else(|| previous.result.clone())
                        .or_else(|| previous.input.clone())
                        .map(Ok)
                        .unwrap_or_else(|| store.load_record_metadata(&previous.id, "selected"))?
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
                    !Self::same_workspace_path(Path::new(path), Path::new(&execution.worktree))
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
                    !Self::same_workspace_path(Path::new(path), Path::new(&execution.worktree))
                })
            {
                return Err("Workspace composition blocked: fixed environment cannot move to another physical slot; no silent path repair/serialization".into());
            }
            store.record_selected(&execution.id, &execution.before, &selected)?;
            environment_input = Some(selected);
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
        if config
            .environment
            .as_ref()
            .is_some_and(|policy| policy.best_effort)
        {
            environment_sources.extend(environment_previous.iter().cloned());
        }
        let mut seen_environments = BTreeSet::new();
        environment_sources.retain(|source| {
            seen_environments.insert((source.environment_ref.clone(), source.launch_ref.clone()))
        });
        let previous_environment_launch = if history_edit {
            self.state
                .nodes
                .get(&execution.node)
                .and_then(|node| node.result.as_ref())
                .filter(|result| {
                    result.layout.as_deref().is_some_and(|layout| {
                        Self::same_workspace_path(Path::new(layout), Path::new(&execution.worktree))
                    })
                })
                .map(|result| result.launch_ref.clone())
        } else {
            None
        };
        Ok(Environment {
            selected: environment_input,
            sources: environment_sources,
            previous: environment_previous,
            previous_launch: previous_environment_launch,
            preserve_failed: preserve_failed_environment,
        })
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
        DependencyIndex::parents(graph).reachable([node])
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
        // The reducer retains obsolete attempts for history only. Don't let
        // their verdicts or workspace errors affect a newer revision either.
        let stale = self.state.stale_node_attempt(execution);
        match result {
            Ok((head, output)) => {
                let mut composite = None;
                let node_environment = if stale || self.state.execution_in_source(execution) {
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
                let feedback_edge = self
                    .state
                    .graph
                    .edges
                    .iter()
                    .find(|edge| !stale && edge.feedback && edge.from == execution.node)
                    // The worker and completion must agree even across a pause
                    // or another node starting while this conversation runs.
                    .filter(|_| !self.state.is_standalone(execution));
                let feedback_source = feedback_edge.is_some();
                if feedback_source {
                    if let Err(error) = engine::feedback(&output) {
                        self.emit(EventKind::Failed {
                            node: execution.node.clone(),
                            execution_id: Some(execution.id.clone()),
                            error: ExecutionFailure::new(FailureKind::Protocol, error),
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
                let metrics = Some(self.store.terminal_metrics(
                    &self.state.run_id,
                    live,
                    previous_bytes,
                    &tail,
                )?);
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
                if let Some(edge) = feedback_edge {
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
                let kind = if self.state.execution_stop_requests.contains(&execution.id) {
                    FailureKind::UserPaused
                } else if self.state.stop_requested {
                    FailureKind::UserStopped
                } else if !stale && self.disk_permits.get(&execution.id)
                    .and_then(disk::Permit::shortage).is_some()
                {
                    FailureKind::WorkspaceDisk
                } else {
                    FailureKind::classify(&error)
                };
                self.emit(EventKind::Failed {
                    node: execution.node.clone(),
                    execution_id: Some(execution.id.clone()),
                    error: ExecutionFailure::new(kind, error.clone()),
                    output_bytes: 0,
                    metrics: None,
                })?;
                if stale {
                    return Ok((None, None));
                }
                if kind == FailureKind::WorkspaceConflict {
                    self.emit(EventKind::Blocked {
                        node: execution.node.clone(),
                        error: ExecutionFailure::new(kind, error),
                    })?;
                }
                self.sync_failed_node_models(Some(std::slice::from_ref(&execution.node)))?;
                Ok((None, None))
            }
        }
    }
}

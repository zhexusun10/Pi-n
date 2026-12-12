//! Runtime planning operations.
use super::*;

impl Runtime {
    pub fn approve(&mut self) -> Result<(), String> {
        self.require_current_file_contract()?;
        if self.state.phase != "awaiting_approval" || self.state.graph.nodes.is_empty() {
            return Err("Only a compiled, unapproved graph can be approved".into());
        }
        let config = self.state.config.as_ref().ok_or("No graph")?;
        let repository = resolve_repository(&self.root, config)?;
        #[cfg(not(feature = "fixture"))]
        if !self.is_serial() && !self.batch_workspaces() {
            crate::native::require_graph_execution()?;
        }
        if self.state.environment_policy.as_deref() == Some("automatic-pending") {
            let (environment, reason) = if self.batch_workspaces() {
                (
                    None,
                    "Native admission is deferred to each dispatch batch".into(),
                )
            } else {
                crate::environment_automatic::resolve(&repository, self.is_serial())?
            };
            self.emit(EventKind::EnvironmentPolicyResolved {
                environment,
                reason,
            })?;
        }
        let config = self.state.config.as_ref().ok_or("No graph")?;
        if let Some(environment) = config
            .environment
            .as_ref()
            .filter(|_| !self.batch_workspaces())
        {
            if self.is_serial() {
                return Err("Managed environments require explicit Graph mode; Planner/Serial keep native source semantics".into());
            }
            if !workspace::is_standard_git(&repository) {
                return Err(
                    "Managed environments currently require a native Git source repository".into(),
                );
            }
            environment.validate()?;
            environment.check_tracked(&repository)?;
        }
        workspace::validate_binding(&repository)?;
        let approval_environment = if self.batch_workspaces() {
            None
        } else {
            self.environments()?
        };
        if let Some(store) = approval_environment {
            if self.state.environment_baseline.is_none() {
                let result = store.initialize(&repository)?;
                self.emit(EventKind::EnvironmentInitialized { result })?;
            }
        }
        // Approval is immutable. Serial/shared Graphs create no snapshot.
        // Private Git sources capture here; plain folders defer to the worker.
        let base = if self.is_serial()
            || self.batch_workspaces()
            || !workspace::is_standard_git(&repository)
        {
            String::new()
        } else {
            workspace::verify(&repository)?;
            snapshot_repository_scoped_with_retry(&repository, &self.exclusions()?)?
        };
        self.emit(EventKind::Approved { base })
    }

    pub fn edit_draft_graph(&mut self, graph: Graph, mut config: Config) -> Result<(), String> {
        self.require_current_file_contract()?;
        let editable_draft = matches!(self.state.phase.as_str(), "rejected" | "awaiting_approval")
            || (self.state.phase == "completed" && self.state.graph.nodes.is_empty());
        if self.state.run_id.is_empty() || self.state.approved || !editable_draft {
            return Err("Only an unapproved graph draft can be edited in place".into());
        }
        let previous = self.state.config.as_ref().ok_or("Missing config")?;
        config.feedback_enabled = previous.feedback_enabled;
        config.post_task_review = previous.post_task_review;
        config.planner_write_tools = previous.planner_write_tools;
        Self::validate_feedback_additions(
            &graph,
            Some(&self.state.graph),
            config.feedback_enabled,
        )?;
        if config.repository != previous.repository {
            return Err("Cannot move a draft to another repository".into());
        }
        if self.state.environment_policy.is_some() {
            if config.environment.is_some() && config.environment != previous.environment {
                return Err("Environment policy is Runtime-owned; draft edits cannot select or override an environment".into());
            }
            config.environment = previous.environment.clone();
        }
        if config.environment != previous.environment && self.state.environment_baseline.is_some() {
            return Err(
                "Environment domain is already initialized for this workspace execution".into(),
            );
        }
        resolve_repository(&self.root, &config)?;
        compile(&graph, true)
            .map_err(|errors| serde_json::to_string(&errors).unwrap_or_default())?;
        #[cfg(feature = "fixture")]
        if !known_engine(&config.engine) {
            return Err("Unknown test actuator".into());
        }
        config.max_feedback = config.max_feedback.min(MAX_FEEDBACK);
        // max_parallel = 0 uses DEFAULT_MAX_PARALLEL; positive values are capped at MAX_GRAPH_NODE_WORKERS.
        config.max_parallel = config.max_parallel.min(MAX_GRAPH_NODE_WORKERS);
        #[cfg(not(feature = "fixture"))]
        if self.state.isolated_workspaces.is_none() {
            crate::native::require_graph_execution()?;
        }
        let invalidated = Some(self.draft_revision_invalidations(&graph)?);
        self.emit(EventKind::DraftEdited { graph, config, invalidated })
    }

    pub fn update_draft_graph(
        &mut self,
        graph: Graph,
        planning_id: String,
        planning: PlanningSummary,
    ) -> Result<(), String> {
        self.require_current_file_contract()?;
        if self.state.approved {
            return self.revise_graph(graph, planning);
        }
        self.validate_feedback_revision(&graph)?;
        resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        compile(&graph, true)
            .map_err(|errors| serde_json::to_string(&errors).unwrap_or_default())?;
        let invalidated = self.draft_revision_invalidations(&graph)?;
        let graph = (graph != self.state.graph).then_some(graph);
        self.emit(EventKind::GraphRevised {
            graph,
            planning_id,
            planning,
            invalidated,
            source_head: None,
        })
    }

    /// Replace only an unstarted node's task, without resetting the Run or its state.
    pub fn update_unstarted_node_task(
        &mut self,
        node: &str,
        old_task: &str,
        task: &str,
    ) -> Result<(), String> {
        self.require_current_file_contract()?;
        if self.state.run_id.is_empty() || self.is_serial() {
            return Err("Node task edits require an existing Graph run".into());
        }
        let current = self
            .state
            .graph
            .nodes
            .iter()
            .find(|item| item.id == node)
            .ok_or("Node no longer exists")?;
        if current.task != old_task {
            return Err("Node task changed; reload and try again".into());
        }
        if self
            .state
            .executions
            .iter()
            .any(|execution| execution.node == node)
        {
            return Err("Node has already started; reload before editing its task".into());
        }
        let task = task.trim();
        if task.is_empty() {
            return Err("Enter a node task".into());
        }
        if current.task == task {
            return Ok(());
        }
        let mut graph = self.state.graph.clone();
        graph
            .nodes
            .iter_mut()
            .find(|item| item.id == node)
            .unwrap()
            .task = task.into();
        compile(&graph, true)
            .map_err(|errors| serde_json::to_string(&errors).unwrap_or_default())?;
        self.emit(EventKind::NodeTaskUpdated {
            node: node.into(),
            task: task.into(),
        })
    }

    /// Add exactly one node to the current graph, preserving Planner history.
    /// The caller holds the Run mutex and excludes concurrent Planner turns.
    pub fn add_manual_node(&mut self, mut request: ManualNodeRequest) -> Result<(), String> {
        self.require_current_file_contract()?;
        if self.state.run_id.is_empty() || self.is_serial() {
            return Err("Manual nodes require an existing Graph run".into());
        }
        // A launched published result owns a physical workspace and commits its
        // own phase when it finishes. A concurrent revision could otherwise
        // dispatch a second writer or have its phase overwritten on settlement.
        if self.result_writer_active() {
            return Err("Wait for the published result to finish before adding a node".into());
        }
        if matches!(
            self.state.phase.as_str(),
            "publishing" | "merging" | "publication_failed" | "followup"
        ) || self
            .state
            .mergers
            .iter()
            .any(|merger| merger.status == "running")
            || self.state.nodes.values().any(|node| {
                node.source_direct_recovery
                    || node
                        .pending_messages
                        .iter()
                        .any(|message| message.source_direct)
            })
        {
            return Err(
                "Wait for publication or the active follow-up to finish before adding a node"
                    .into(),
            );
        }
        // Existing Runs freeze their session-level Feedback setting.
        let feedback_enabled = self
            .state
            .config
            .as_ref()
            .is_some_and(|config| config.feedback_enabled);
        if request.feedback && !feedback_enabled {
            return Err("Enable Feedback in Settings before adding a feedback edge".into());
        }
        request.node.id = request.node.id.trim().to_string();
        if request.feedback && request.to.as_deref().unwrap_or("").is_empty() {
            return Err("A feedback edge requires a target node".into());
        }
        let mut graph = self.state.graph.clone();
        if let Some(from) = &request.from {
            graph.edges.push(Edge {
                from: from.clone(),
                to: request.node.id.clone(),
                feedback: false,
            });
        }
        if let Some(to) = &request.to {
            graph.edges.push(Edge {
                from: request.node.id.clone(),
                to: to.clone(),
                feedback: request.feedback,
            });
        }
        graph.nodes.push(request.node);
        // Share the compiler's canonical transitive reduction so both direct
        // edge splits and multi-hop indirect paths prune redundant dependencies
        // instead of rejecting with E209.
        crate::compiler::transitive_reduce(&mut graph);
        compile(&graph, true).map_err(|errors| {
            errors
                .into_iter()
                .map(|error| format!("{}: {}", error.code, error.message))
                .collect::<Vec<_>>()
                .join("\n")
        })?;

        let affected = self.revision_affected(&graph);
        let mut confirmation_scope = affected.clone();
        if request.feedback {
            if let Some(to) = &request.to {
                // Feedback does not invalidate immediately, but an applied
                // verdict can later re-run the target and its descendants.
                confirmation_scope.extend(downstream(&graph, to));
            }
        }
        for name in &confirmation_scope {
            if let Some(node) = self
                .state
                .nodes
                .get(name)
                .filter(|node| node.status == "completed")
            {
                if !request.confirmed_completed.iter().any(|confirmed| {
                    confirmed.id == *name
                        && confirmed.revision == node.revision
                        && confirmed.head == node.head
                }) {
                    return Err("Completed results changed or require confirmation; review the graph and confirm again".into());
                }
            }
        }
        if self
            .state
            .executions
            .iter()
            .any(|execution| execution.status == "running" && affected.contains(&execution.node))
        {
            return Err("Pause or wait for affected running nodes before adding this node".into());
        }
        if !self.state.approved {
            let editable_draft =
                matches!(self.state.phase.as_str(), "rejected" | "awaiting_approval")
                    || (self.state.phase == "completed" && self.state.graph.nodes.is_empty());
            if !editable_draft {
                return Err("Only an unapproved graph draft can be edited in place".into());
            }
            if self.state.executions.is_empty() {
                return self
                    .edit_draft_graph(graph, self.state.config.clone().ok_or("Missing config")?);
            }
            // Post-review manual insertions retain their confirmation and edit history.
        }
        let invalidated = affected
            .into_iter()
            .filter(|name| graph.nodes.iter().any(|node| node.id == *name))
            .collect();
        // As with Planner revisions, include source edits made since approval
        // or publication. A reclaimed plain-directory shadow remains lazy.
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        let source_head = if !self.state.approved
            || self.batch_workspaces()
            || (!workspace::is_standard_git(&repository)
                && workspace::shadow_repo_if_exists(&repository)?.is_none())
        {
            None
        } else {
            Some(snapshot_repository_scoped_with_retry(
                &repository,
                &self.exclusions()?,
            )?)
        };
        self.emit(EventKind::ManualGraphRevised {
            graph,
            invalidated,
            source_head,
        })?;
        if self.state.approved && !self.active() {
            let _ = self.retire_idle_workspace_slots();
        }
        Ok(())
    }

    /// Snapshot the authoritative committed graph and completed nodes when a
    /// Planner tool starts. Rerun risk includes finished work even when
    /// read_graph still reports it as awaiting_integration.
    pub fn planner_revision_context(&self) -> PlannerRevisionContext {
        PlannerRevisionContext {
            graph: self.state.graph.clone(),
            completed_nodes: self
                .state
                .nodes
                .iter()
                .filter(|(_, node)| node.status == "completed")
                .map(|(name, _)| name.clone())
                .collect(),
            approved: self.state.approved,
        }
    }

    /// Preview a committed revision's status transitions without changing the Run.
    /// Only read_graph distinguishes finished private work from delivered results.
    pub(crate) fn planner_node_statuses(&self, candidate: &Graph) -> BTreeMap<String, String> {
        let invalidated = if self.state.graph != *candidate
            && (self.state.approved || !self.state.executions.is_empty())
        {
            Self::revision_invalidated_between(&self.state.graph, candidate)
        } else {
            BTreeSet::new()
        };
        let composing: BTreeSet<_> = self
            .state
            .mergers
            .iter()
            .filter(|merger| merger.status == "running")
            .filter_map(|merger| merger.node.strip_prefix("merge:"))
            .collect();
        // A downstream handoff advances the live slot head of every ancestor.
        // Delivery, however, uses each producer's own latest surviving attempt.
        let superseded: BTreeSet<_> = self.state.superseded_execution_ids.iter().collect();
        let mut latest = BTreeMap::new();
        for execution in &self.state.executions {
            if execution.status == "completed" && !superseded.contains(&execution.id) {
                latest.insert(execution.node.as_str(), execution);
            }
        }
        let published: BTreeSet<_> = self.state.published_heads.iter().collect();
        let entry_result = self.state.result_execution.as_ref()
            .filter(|entry| entry.status == "completed")
            .and_then(|entry| entry.result.as_ref());
        candidate
            .nodes
            .iter()
            .map(|node| {
                let status = match self.state.nodes.get(&node.id) {
                    None => "waiting",
                    Some(state) if invalidated.contains(&node.id) => state.invalidated_status(),
                    Some(state) if state.status == "completed" => {
                        // A later business entry is an independent writer: it
                        // replaces the node result without rewriting its attempt.
                        let entry = entry_result.filter(|entry| {
                            state.result.as_ref().is_some_and(|result| result.generation == entry.generation)
                        });
                        let head = entry.map(|result| &result.code_ref)
                            .or_else(|| latest.get(node.id.as_str()).and_then(|attempt| attempt.after.as_ref()))
                            .or(state.head.as_ref()); // Legacy snapshot without attempt evidence.
                        if head.is_some_and(|head| {
                            head.is_empty() // Direct source writer.
                                || published.contains(head)
                                || (entry.is_some() && self.state.published_head.as_ref() == Some(head))
                        }) {
                            "completed"
                        } else {
                            "awaiting_integration"
                        }
                    }
                    Some(state) => state.visible_status(composing.contains(node.id.as_str())),
                };
                let status = match status {
                    "dirty" | "blocked" => "waiting",
                    status => status,
                };
                (node.id.clone(), status.into())
            })
            .collect()
    }

    /// Nodes whose work or dependencies change, plus consumers of those nodes.
    /// Removed nodes must also finish before their execution state is discarded.
    pub fn revision_affected(&self, graph: &Graph) -> BTreeSet<String> {
        Self::revision_affected_between(&self.state.graph, graph)
    }

    fn revision_affected_between(previous: &Graph, graph: &Graph) -> BTreeSet<String> {
        let names: BTreeSet<_> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        let mut affected: BTreeSet<String> = previous
            .nodes
            .iter()
            .filter(|node| !names.contains(node.id.as_str()))
            .map(|node| node.id.clone())
            .collect();
        for node in &graph.nodes {
            if Self::node_revision_changes(previous, graph, &node.id) != (false, false, false) {
                affected.extend(downstream(graph, &node.id));
            }
        }
        affected
    }

    // Share the exact change predicates between invalidation and its explanation.
    pub(super) fn node_revision_changes(
        previous: &Graph,
        graph: &Graph,
        id: &str,
    ) -> (bool, bool, bool) {
        let (Some(old), Some(node)) = (
            previous.nodes.iter().find(|node| node.id == id),
            graph.nodes.iter().find(|node| node.id == id),
        ) else {
            return (false, false, false);
        };
        let inputs = |g: &Graph| {
            g.edges
                .iter()
                .filter(|edge| edge.to == id && !edge.feedback)
                .map(|edge| edge.from.clone())
                .collect::<BTreeSet<_>>()
        };
        let reviews = |g: &Graph| {
            g.edges
                .iter()
                .filter(|edge| edge.from == id && edge.feedback)
                .map(|edge| edge.to.clone())
                .collect::<BTreeSet<_>>()
        };
        (
            old.task != node.task,
            inputs(previous) != inputs(graph),
            reviews(previous) != reviews(graph),
        )
    }

    fn retained_revision_affected(
        graph: &Graph,
        affected: BTreeSet<String>,
    ) -> BTreeSet<String> {
        let names: BTreeSet<_> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        affected
            .into_iter()
            .filter(|name| names.contains(name.as_str()))
            .collect()
    }

    pub(super) fn revision_invalidated_between(
        previous: &Graph,
        graph: &Graph,
    ) -> BTreeSet<String> {
        Self::retained_revision_affected(graph, Self::revision_affected_between(previous, graph))
    }

    /// Nodes whose workspace results have already been published to source in
    /// this Run. They may be reworked (task/input edits), never removed — even
    /// while a rework is pending (`dirty`). Completed nodes in a newer private
    /// batch whose heads have not been delivered yet remain removable.
    pub(crate) fn published_node_ids(&self) -> Vec<String> {
        self.delivery_protected_nodes(&[])
    }

    /// Publication pins its inputs before writing source. A concurrent draft
    /// must not accept a deletion which will be illegal as soon as it commits.
    pub(crate) fn planner_unremovable_nodes(&self) -> Vec<String> {
        let pinned = self.state.publication.as_ref()
            .filter(|_| matches!(self.state.phase.as_str(), "publishing" | "merging"))
            .map_or(&[][..], |publication| publication.heads.as_slice());
        self.delivery_protected_nodes(pinned)
    }

    fn delivery_protected_nodes(&self, pinned: &[String]) -> Vec<String> {
        if self.state.published_head.is_none() && pinned.is_empty() {
            return Vec::new();
        }
        let delivered = |head: &String| self.state.published_heads.contains(head) || pinned.contains(head);
        let mut published = BTreeSet::new();
        let mut delivered_attempts = BTreeSet::new();
        for execution in &self.state.executions {
            if execution
                .after
                .as_ref()
                .is_some_and(|head| !head.is_empty() && delivered(head))
            {
                published.insert(execution.node.clone());
                published.extend(execution.workspace_lineage.iter().cloned());
                delivered_attempts.insert(execution.id.as_str());
            }
        }
        // A fan-out input may have been copied, not physically inherited. Use
        // its producer's dispatch-time topology, never the latest revision.
        let mut topology = None;
        for event in &self.state.events {
            if delivered_attempts.is_empty() { break; }
            match &event.kind {
                EventKind::Created { graph, .. } | EventKind::DraftEdited { graph, .. }
                | EventKind::ManualGraphRevised { graph, .. }
                | EventKind::GraphRevised { graph: Some(graph), .. } => topology = Some(graph),
                EventKind::Started { execution, .. } if delivered_attempts.remove(execution.id.as_str()) => {
                    if let Some(graph) = topology {
                        published.extend(Self::dependency_ancestors_in(graph, &execution.node));
                    }
                }
                _ => {}
            }
        }
        self.state
            .nodes
            .iter()
            .filter(|(id, node)| {
                published.contains(id.as_str())
                    || (node.status == "completed"
                        && node.head.as_ref().is_some_and(|head| head.is_empty() || delivered(head)))
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn removes_delivery_inputs(&self, graph: &Graph, pinned: &[String]) -> bool {
        let protected = self.delivery_protected_nodes(pinned);
        if protected.is_empty() {
            return false;
        }
        let names: BTreeSet<_> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        protected.iter().any(|id| !names.contains(id.as_str()))
    }

    pub(crate) fn validate_published_nodes(&self, graph: &Graph) -> Result<(), String> {
        if self.removes_delivery_inputs(graph, &[]) {
            return Err("Cannot remove already published nodes from this run".into());
        }
        Ok(())
    }

    fn draft_revision_invalidations(&self, graph: &Graph) -> Result<Vec<String>, String> {
        self.validate_published_nodes(graph)?;
        if self.state.executions.is_empty() || self.state.graph == *graph {
            return Ok(Vec::new());
        }
        Ok(Self::revision_invalidated_between(&self.state.graph, graph).into_iter().collect())
    }

    /// Use the same writer set when draining a revision and when committing it.
    pub(crate) fn revision_writers_active(&self, affected: &BTreeSet<String>) -> bool {
        self.state
            .executions
            .iter()
            .any(|execution| execution.status == "running" && affected.contains(&execution.node))
            || self.state.mergers.iter().any(|merger| {
                merger.status == "running"
                    && merger
                        .node
                        .strip_prefix("merge:")
                        .is_none_or(|node| affected.contains(node))
            })
    }

    /// Apply a planner revision without discarding unrelated work. The caller
    /// must wait for any affected in-flight execution before replacing the graph.
    pub fn revise_graph(&mut self, graph: Graph, planning: PlanningSummary) -> Result<(), String> {
        self.require_current_file_contract()?;
        if self.result_writer_active() {
            return Err("Wait for the published result to finish before revising the graph".into());
        }
        if !self.state.approved
            || self.is_serial()
            || matches!(
                self.state.phase.as_str(),
                "publishing" | "merging" | "publication_failed"
            )
        {
            return Err(
                "Wait for active executions/publication before revising the approved graph".into(),
            );
        }
        let repository = resolve_repository(
            &self.root,
            self.state.config.as_ref().ok_or("Missing config")?,
        )?;
        self.validate_feedback_revision(&graph)?;
        compile(&graph, true)
            .map_err(|errors| serde_json::to_string(&errors).unwrap_or_default())?;
        self.validate_published_nodes(&graph)?;
        let affected = self.revision_affected(&graph);
        if self.revision_writers_active(&affected) {
            return Err("Wait for affected running nodes or mergers before revising the graph".into());
        }
        // New consumers of changed nodes must also be invalidated; all others
        // retain their heads, revisions, execution history and worktrees.
        let invalidated: Vec<_> = Self::retained_revision_affected(&graph, affected)
            .into_iter()
            .collect();
        // Capture the real source after Planner's native writes. Persist the
        // input head with the revision so reloads cannot fall back to old files.
        // Plain directories that were never materialized (no node dispatched
        // yet) have no snapshot to record; the eventual first dispatch will
        // materialize from the current source files instead.
        let source_head = if self.batch_workspaces()
            || (!workspace::is_standard_git(&repository)
                && workspace::shadow_repo_if_exists(&repository)?.is_none())
        {
            None
        } else {
            Some(snapshot_repository_scoped_with_retry(
                &repository,
                &self.exclusions()?,
            )?)
        };
        let graph = (graph != self.state.graph).then_some(graph);
        self.emit(EventKind::GraphRevised {
            graph,
            planning_id: planning.planning_id.clone(),
            planning,
            invalidated,
            source_head,
        })?;
        if self.state.approved && !self.active() {
            let _ = self.retire_idle_workspace_slots();
        }
        Ok(())
    }

    /// Synchronize this conversation's model selection to unstarted and failed
    /// nodes. Never dispatch jobs, rewrite history, or touch another Run's settings.
    pub fn update_node_models(&mut self, config: &Config) -> Result<(), String> {
        config.validate_model_settings()?;
        let Some(original) = self.state.config.as_ref() else {
            return Ok(());
        };
        // The event only records the conversation selection and never rewrites
        // results, publication evidence, or already-executed nodes, so it is
        // safe in every phase.
        let settings = RunModelConfig::from_config(config);
        let previous = self
            .state
            .model_config
            .clone()
            .unwrap_or_else(|| RunModelConfig::from_config(original));
        if settings == previous {
            // A previous save may have happened while a node was still running.
            // Reconcile it once failed even when this save is otherwise unchanged.
            return self.sync_failed_node_models(None);
        }
        let node_settings = settings.node_agent_settings();
        let previous_node = previous.node_agent_settings();
        if node_settings.model.is_empty() && !previous_node.model.is_empty() {
            return Ok(());
        }
        // A Compile conversation can have a Planner before it has a saved
        // execution model. Persist the role selection without retargeting nodes.
        let nodes = if node_settings.model.is_empty() || node_settings == previous_node {
            // Planner changes are conversation settings only; they
            // must never opt a failed Node Agent attempt into Continue.
            Vec::new()
        } else {
            let started: BTreeSet<_> = self
                .state
                .executions
                .iter()
                .map(|execution| execution.node.as_str())
                .collect();
            // A node's own composition failure is projected as blocked, unlike
            // descendants blocked only by an upstream failure.
            let preparation_failures: BTreeSet<_> = self
                .state
                .nodes
                .keys()
                .filter(|name| self.state.node_has_own_blocked_failure(name))
                .cloned()
                .collect();
            self.state
                .nodes
                .iter()
                .filter_map(|(name, node)| {
                    let unstarted = matches!(node.status.as_str(), "waiting" | "blocked" | "dirty")
                        && !started.contains(name.as_str());
                    let failed = node.status == "failed"
                        && self
                            .state
                            .executions
                            .iter()
                            .rev()
                            .find(|execution| {
                                execution.node == *name
                                    && !self.state.superseded_execution_ids.contains(&execution.id)
                            })
                            .is_some_and(|execution| execution.status == "failed");
                    (!node.model_override
                        && (unstarted || failed || preparation_failures.contains(name))
                        && node.model_config.as_ref().unwrap_or(&previous_node) != &node_settings)
                        .then(|| name.clone())
                })
                .collect()
        };
        self.emit(EventKind::ConversationModelsUpdated { settings, nodes })?;
        self.sync_failed_node_models(None)
    }

    /// A model change saved while an attempt was running must take effect if
    /// that attempt later fails, but never alter a live or completed writer.
    /// Reconciliation also repairs Runs saved by older backends before retry.
    pub(super) fn sync_failed_node_models(
        &mut self,
        only: Option<&[String]>,
    ) -> Result<(), String> {
        let Some(settings) = self.state.model_config.clone() else {
            return Ok(());
        };
        let Some(original) = self.state.config.as_ref() else {
            return Ok(());
        };
        let node_settings = settings.node_agent_settings();
        if node_settings.model.is_empty() {
            return Ok(());
        }
        let original_node = original.node_agent_settings();
        let nodes: Vec<_> = self
            .state
            .nodes
            .iter()
            .filter_map(|(name, node)| {
                if node.model_override || only.is_some_and(|names| !names.contains(name)) {
                    return None;
                }
                let failed = node.status == "failed"
                    && self
                        .state
                        .executions
                        .iter()
                        .rev()
                        .find(|execution| {
                            execution.node == *name
                                && !self.state.superseded_execution_ids.contains(&execution.id)
                        })
                        .is_some_and(|execution| execution.status == "failed");
                ((failed || self.state.node_has_own_blocked_failure(name))
                    && node.model_config.as_ref().unwrap_or(&original_node) != &node_settings)
                    .then(|| name.clone())
            })
            .collect();
        if nodes.is_empty() {
            return Ok(());
        }
        self.emit(EventKind::ConversationModelsUpdated { settings, nodes })
    }
}

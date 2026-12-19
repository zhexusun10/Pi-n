//! Reconcile applied DAG verdicts with the execution identities kept by a revision.
use super::*;

impl NodeState {
    pub(super) fn clear_feedback_inputs(&mut self) {
        self.feedback_inputs.clear();
        self.feedback_parts.clear();
        self.feedback_claims.clear();
    }

    pub(super) fn bind_feedback_inputs(&mut self, input: &FeedbackWorkspace) {
        for (index, source) in input.sources().enumerate() {
            if let Some(&bytes) = input.instruction_lengths.get(index) {
                self.feedback_parts
                    .push((source.source_execution_id.clone(), bytes));
            }
            self.feedback_inputs
                .insert(source.source_execution_id, source.head);
        }
    }

    /// Keep the original application order. Never parse separators in model text
    /// or let an older, unpartitioned prompt carry a withdrawn review forward.
    fn remaining_feedback(&self, retired: &BTreeSet<&str>) -> Option<String> {
        if self.feedback_parts.len() != self.feedback_inputs.len() {
            return None;
        }
        let mut rest = self.instruction.as_str();
        let mut kept = Vec::new();
        for (index, (id, bytes)) in self.feedback_parts.iter().enumerate() {
            if index > 0 {
                rest = rest.strip_prefix("\n\n")?;
            }
            let (part, tail) = rest.split_at_checked(*bytes)?;
            if !retired.contains(id.as_str()) {
                kept.push(part);
            }
            rest = tail;
        }
        (rest.is_empty() && !kept.is_empty()).then(|| kept.join("\n\n"))
    }
}

impl Snapshot {
    /// A private repair can include files from a reverse edge, even though
    /// publication only names the repaired head. Preserve those origins on
    /// later edits of the same unpublished result as well.
    pub(super) fn record_feedback_dependencies(&mut self, node: &str, head: &str) {
        if head.is_empty() {
            return;
        }
        let Some(state) = self.nodes.get(node) else {
            return;
        };
        if state.feedback_inputs.is_empty() && self.feedback_dependencies.is_empty() {
            return;
        }
        let mut senders = BTreeSet::new();
        for (id, input) in &state.feedback_inputs {
            if !input.is_empty() && !self.published_heads.contains(input) {
                senders.insert(id.clone());
            }
        }
        for input in state.head.iter().chain(state.feedback_inputs.values()) {
            if let Some(inherited) = self.feedback_dependencies.get(input) {
                senders.extend(inherited.iter().cloned());
            }
        }
        if !senders.is_empty() {
            self.feedback_dependencies
                .entry(head.to_owned())
                .or_default()
                .extend(senders);
        }
    }

    /// Reviewers are downstream in the dependency graph. Removing or retasking
    /// one therefore does not invalidate its upstream target in RevisionDelta.
    /// Retract only outstanding repairs, never previously completed work.
    pub(super) fn reconcile_feedback_inputs(&mut self) {
        if self.superseded_execution_ids.is_empty()
            || !self
                .nodes
                .values()
                .any(|node| !node.feedback_inputs.is_empty())
        {
            return;
        }
        let retired: BTreeSet<_> = self
            .superseded_execution_ids
            .iter()
            .map(String::as_str)
            .collect();
        let mut abandoned = Vec::new();
        for (target, node) in &mut self.nodes {
            if !node
                .feedback_inputs
                .keys()
                .any(|id| retired.contains(id.as_str()))
            {
                continue;
            }

            // A failed or manually resolved repair may already have composed
            // the withdrawn files. Never retry that slot or its bound prompt.
            let mut previous = None;
            let prior_attempts = abandoned.len();
            for attempt in self
                .executions
                .iter()
                .rev()
                .filter(|e| e.node == *target && !retired.contains(e.id.as_str()))
            {
                if attempt.status == "completed" {
                    previous = Some(attempt);
                    break;
                }
                abandoned.push(attempt.id.clone());
            }
            let remaining = node.remaining_feedback(&retired);
            if abandoned.len() == prior_attempts {
                // An unstarted repair never spent this round. A replacement
                // reviewer on the same edge can still request its first fix.
                for sender in self.executions.iter().filter(|e| {
                    node.feedback_inputs.contains_key(&e.id)
                        && (remaining.is_none() || retired.contains(e.id.as_str()))
                }) {
                    let key = feedback_key(&sender.node, target);
                    if let Some(count) = self.feedback_counts.get_mut(&key) {
                        if *count > 1 {
                            *count -= 1;
                        } else {
                            self.feedback_counts.remove(&key);
                        }
                    }
                }
            }
            node.head = previous.and_then(|e| e.after.clone());
            node.result = previous.and_then(|e| e.result.clone());
            node.baseline_head = None;
            node.error = None;
            node.failure_kind = None;
            node.continuation = false;
            // Started removed these exact messages from the FIFO. The
            // abandoned input binding also contains withdrawn reviewer text,
            // so restore the original turns ahead of later additions instead.
            if !node.feedback_claims.is_empty() {
                node.feedback_claims.append(&mut node.pending_messages);
                node.pending_messages = std::mem::take(&mut node.feedback_claims);
            }
            if let Some(instruction) = remaining {
                node.feedback_inputs
                    .retain(|id, _| !retired.contains(id.as_str()));
                node.feedback_parts
                    .retain(|(id, _)| !retired.contains(id.as_str()));
                node.instruction = instruction;
                node.status = "dirty".into();
            } else {
                node.clear_turn_directive();
                if node.head.is_some() && node.pending_messages.is_empty() {
                    node.status = "completed".into();
                } else {
                    // User messages queued behind a verdict still own their turn.
                    node.human_instruction = node.head.is_some();
                    node.baseline_head = node.head.clone();
                    node.status = "dirty".into();
                }
            }
        }
        self.superseded_execution_ids.extend(abandoned);
    }
}

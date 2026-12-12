//! Pure dependency/slot decision. Reads a single projection; no session, Git,
//! store or clock access. Workspace policy narrows this result before truncation.
use super::*;

pub(super) struct Decision {
    pub(super) parents: BTreeMap<String, Vec<String>>,
    pub(super) blocked: Vec<String>,
    pub(super) ready: Vec<Node>,
    pub(super) slots: usize,
}

pub(super) fn decide(
    state: &Snapshot,
    busy: &BTreeSet<String>,
    parallelism: usize,
    serial: bool,
) -> Decision {
    let limit = match (serial, parallelism) {
        (true, _) => 1,
        (_, 0) => DEFAULT_MAX_PARALLEL,
        (_, n) => n.min(MAX_GRAPH_NODE_WORKERS),
    };
    let running = state
        .nodes
        .values()
        .filter(|s| s.status == "running")
        .count();
    let live: BTreeSet<_> = state
        .executions
        .iter()
        .filter(|e| e.status == "running")
        .map(|e| e.node.as_str())
        .collect();
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in state.graph.edges.iter().filter(|e| !e.feedback) {
        parents
            .entry(edge.to.clone())
            .or_default()
            .push(edge.from.clone());
        children.entry(&edge.from).or_default().push(&edge.to);
    }
    // Propagate failures once per edge. Preserve the old graph order within
    // each propagation wave, including a busy feedback node acting as a gate.
    let mut frontier = Vec::new();
    let mut candidates = BTreeMap::new();
    for (index, node) in state.graph.nodes.iter().enumerate() {
        match state.nodes[&node.id].status.as_str() {
            "failed" | "blocked" => frontier.push(node.id.as_str()),
            "waiting" | "dirty" if !busy.contains(&node.id) => {
                candidates.insert(node.id.as_str(), index);
            }
            _ => {}
        }
    }
    let mut blocked = Vec::new();
    while !frontier.is_empty() {
        let mut wave = Vec::new();
        for name in frontier.drain(..) {
            for &child in children.get(name).into_iter().flatten() {
                if let Some(index) = candidates.remove(child) {
                    wave.push((index, child));
                }
            }
        }
        wave.sort_unstable_by_key(|&(index, _)| index);
        for (_, child) in wave {
            blocked.push(child.to_owned());
            frontier.push(child);
        }
    }
    let mut ready: Vec<_> = state
        .graph
        .nodes
        .iter()
        .filter(|node| {
            candidates.contains_key(node.id.as_str())
                && !live.contains(node.id.as_str())
                && parents
                    .get(&node.id)
                    .is_none_or(|deps| deps.iter().all(|p| state.nodes[p].status == "completed"))
        })
        .cloned()
        .collect();
    if let Some(plan) = &state.plan {
        let mut ranks = BTreeMap::new();
        for (rank, layer) in plan.execution_batches.iter().enumerate() {
            for name in layer {
                ranks.entry(name).or_insert(rank);
            }
        }
        ready.sort_by_key(|node| ranks.get(&node.id).copied().unwrap_or(usize::MAX));
    }
    Decision {
        parents,
        blocked,
        ready,
        slots: limit.saturating_sub(running),
    }
}

pub(super) enum Idle {
    Settle,
    Publish(Vec<String>),
}

/// Source-native edits are already delivered. Batch mode has a separate
/// handoff barrier. Never try to merge a previously delivered (and possibly
/// reclaimed) Git object again after an unchanged Planner revision.
pub(super) fn idle(state: &Snapshot, delivered_in_place: bool) -> Result<Idle, String> {
    if delivered_in_place
        || state.phase == "followup"
        || state.nodes.values().any(|n| n.status != "completed")
    {
        return Ok(Idle::Settle);
    }
    let mut terminals: Vec<&String> = if let Some(plan) = &state.plan {
        plan.terminals.iter().collect()
    } else {
        let parents: BTreeSet<_> = state
            .graph
            .edges
            .iter()
            .filter(|edge| !edge.feedback)
            .map(|edge| &edge.from)
            .collect();
        state
            .graph
            .nodes
            .iter()
            .map(|node| &node.id)
            .filter(|id| !parents.contains(id))
            .collect()
    };
    if terminals.is_empty() {
        terminals.extend(state.graph.nodes.iter().map(|node| &node.id));
    }
    let mut heads = Vec::new();
    for id in terminals {
        let head = state.nodes[id]
            .head
            .as_ref()
            .ok_or("Completed node has no snapshot")?;
        if !head.is_empty() {
            heads.push(head.clone());
        }
    }
    if state.published_head.is_some() {
        heads = Runtime::undelivered_heads(&state.published_heads, &heads);
    }
    Ok(if heads.is_empty() {
        Idle::Settle
    } else {
        Idle::Publish(heads)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_pipeline_scheduler_propagates_in_graph_order_without_crossing_feedback() {
        let mut state = Snapshot::default();
        for name in ["a", "d", "c", "b", "free"] {
            state.graph.nodes.push(Node {
                id: name.into(),
                task: name.into(),
            });
            state.nodes.insert(name.into(), NodeState::default());
        }
        state.nodes.get_mut("a").unwrap().status = "failed".into();
        for (from, to, feedback) in [
            ("a", "b", false),
            ("a", "c", false),
            ("b", "d", false),
            ("a", "free", true),
        ] {
            state.graph.edges.push(Edge {
                from: from.into(),
                to: to.into(),
                feedback,
            });
        }
        let plan = decide(&state, &BTreeSet::new(), 2, false);
        assert_eq!(plan.blocked, ["c", "b", "d"]);
        assert_eq!(plan.ready[0].id, "free");
        let plan = decide(&state, &BTreeSet::from(["b".into()]), 2, true);
        assert_eq!(plan.blocked, ["c"]);
        assert_eq!(plan.slots, 1);
        assert_eq!(state.nodes["c"].status, "waiting");
        for (id, node) in &mut state.nodes {
            node.status = "completed".into();
            node.head = Some(id.clone());
        }
        state.published_head = Some("prior".into());
        state.published_heads = vec!["c".into(), "free".into()];
        assert!(matches!(idle(&state, false).unwrap(), Idle::Publish(heads) if heads == ["d"]));
        assert!(matches!(idle(&state, true).unwrap(), Idle::Settle));
        state.published_heads.push("d".into());
        assert!(matches!(idle(&state, false).unwrap(), Idle::Settle));
    }
}

//! Pure dependency/slot decision. Reads a single projection; no session, Git,
//! store or clock access. Workspace policy narrows this result before truncation.
use super::*;
use crate::compiler::DependencyIndex;

pub(super) struct Decision {
    pub(super) parents: BTreeMap<String, Vec<String>>,
    pub(super) blocked: Vec<String>,
    pub(super) ready: Vec<Node>,
    pub(super) slots: usize,
}

pub(super) fn decide(
    state: &Snapshot,
    children: &DependencyIndex<'_>,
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
    let inputs = DependencyIndex::parents(&state.graph);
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
            for &child in children.neighbors(name) {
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
                && inputs
                    .neighbors(&node.id)
                    .iter()
                    .all(|&p| state.nodes[p].status == "completed")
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
    // Only ready nodes need owned inputs after admission starts mutating state.
    let parents = ready
        .iter()
        .filter_map(|node| {
            let deps = inputs.neighbors(&node.id);
            (!deps.is_empty()).then(|| {
                (
                    node.id.clone(),
                    deps.iter().map(|&p| p.to_owned()).collect(),
                )
            })
        })
        .collect();
    Decision {
        parents,
        blocked,
        ready,
        slots: limit.saturating_sub(running),
    }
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
        let children = DependencyIndex::children(&state.graph);
        let plan = decide(&state, &children, &BTreeSet::new(), 2, false);
        assert_eq!(plan.blocked, ["c", "b", "d"]);
        assert_eq!(plan.ready[0].id, "free");
        let plan = decide(&state, &children, &BTreeSet::from(["b".into()]), 2, true);
        assert_eq!(plan.blocked, ["c"]);
        assert_eq!(plan.slots, 1);
        assert_eq!(state.nodes["c"].status, "waiting");
        for node in state.nodes.values_mut() {
            node.status = "completed".into();
        }
        let plan = decide(&state, &children, &BTreeSet::new(), 2, false);
        assert!(plan.ready.is_empty() && plan.blocked.is_empty());
        state.nodes.get_mut("d").unwrap().status = "waiting".into();
        let plan = decide(&state, &children, &BTreeSet::new(), 2, false);
        assert_eq!(plan.parents.len(), 1);
        assert_eq!(plan.parents["d"], ["b"]);
    }
}

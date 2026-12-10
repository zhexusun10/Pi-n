import type { Edge } from "@xyflow/react";
import type { WorkNode } from "../components/graph/TaskNode";

export type GraphFilter = "all" | "running" | "awaiting_approval" | "failed" | "completed";

export function filterGraph(nodes: WorkNode[], edges: Edge[], filter: GraphFilter, awaitingApproval: boolean) {
  if (filter === "all") return { nodes, edges };
  const visible = nodes.filter(({ data }) => filter === "awaiting_approval"
    ? awaitingApproval && data.status === "waiting" : data.status === filter);
  const ids = new Set(visible.map(node => node.id));
  return { nodes: visible, edges: edges.filter(edge => ids.has(edge.source) && ids.has(edge.target)) };
}

/** Walk each direction separately so converging branches don't pull in siblings. */
export function dependencyChain(edges: Edge[], focus: string) {
  const nodes = new Set([focus]);
  const links = new Set<string>();
  for (const direction of ["source", "target"] as const) {
    const adjacent = new Map<string, Edge[]>();
    for (const edge of edges) {
      if (edge.data?.isFeedback) continue;
      const key = edge[direction];
      const list = adjacent.get(key);
      if (list) list.push(edge); else adjacent.set(key, [edge]);
    }
    const seen = new Set([focus]);
    for (const id of seen) {
      for (const edge of adjacent.get(id) ?? []) {
        const next = direction === "source" ? edge.target : edge.source;
        seen.add(next);
        nodes.add(next);
        links.add(edge.id);
      }
    }
  }
  // Show rework between chain members and any route directly touching focus.
  for (const edge of edges) {
    if (edge.data?.isFeedback && (edge.source === focus || edge.target === focus ||
        (nodes.has(edge.source) && nodes.has(edge.target)))) links.add(edge.id);
  }
  for (const edge of edges) {
    if (links.has(edge.id)) { nodes.add(edge.source); nodes.add(edge.target); }
  }
  return { nodes, links };
}

/** Prefer the most recent failure, then the most recently started active card. */
export function followTarget(nodes: WorkNode[], awaitingApproval: boolean) {
  let target: WorkNode | undefined;
  let bestPriority = 0, bestTime = 0;
  for (const node of nodes) {
    const { status, execution } = node.data;
    const priority = status === "failed" ? 3 : status === "running" ? 2 : awaitingApproval && status === "waiting" ? 1 : 0;
    if (!priority) continue;
    const time = execution?.completedAt ?? execution?.startedAt ?? 0;
    if (priority > bestPriority || (priority === bestPriority && time > bestTime)) {
      target = node;
      bestPriority = priority;
      bestTime = time;
    }
  }
  return target?.id;
}

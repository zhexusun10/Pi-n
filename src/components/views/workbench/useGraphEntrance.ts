import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Graph } from "../../../types";
import { graphEdgeId } from "../../../lib/graphNodeIdentity";

interface EntranceBatch { nodes: string[]; edges: string[]; expires: number }

/** The workbench is keyed by conversation, including across pending → durable
 * ID promotion. Diff rendered graphs, not tool arguments: an upsert or a pruned
 * edge must not animate twice when an authoritative preview follows it. */
export function useGraphEntrance(graph: Graph, previewing: boolean, freshTurn: boolean) {
  // A fresh turn can stream before the workbench chunk mounts. Only that
  // initial preview starts empty; restored graphs and revisions have a base.
  const previous = useRef<Graph | null>(previewing && freshTurn ? null : graph);
  const [batches, setBatches] = useState<EntranceBatch[]>([]);
  useLayoutEffect(() => {
    const before = previous.current;
    previous.current = graph;
    if (!previewing || before === graph) return;
    const knownNodes = new Set(before?.nodes.map(node => node.id));
    const knownEdges = new Set(before?.edges.map(graphEdgeId));
    const nodes = graph.nodes.map(node => node.id).filter(id => !knownNodes.has(id));
    const edges = graph.edges.map(graphEdgeId).filter(id => !knownEdges.has(id));
    if (!nodes.length && !edges.length) return;
    const batch = { nodes, edges, expires: performance.now() + 1200 };
    setBatches(active => [...active, batch]);
  }, [graph, previewing]);

  // One timer per mounted workbench. Expire batches rather than deleting IDs:
  // an older timeout cannot cancel a newer entrance for the same node.
  const first = batches[0];
  useEffect(() => {
    if (!first) return;
    const timer = setTimeout(() => {
      const through = Math.max(first.expires, performance.now());
      setBatches(active => active.filter(batch => batch.expires > through));
    }, Math.max(0, first.expires - performance.now()));
    return () => clearTimeout(timer);
  }, [first]);
  return useMemo(() => ({
    recentlyAddedNodeNames: new Set(batches.flatMap(batch => batch.nodes)),
    recentlyAddedEdgeIds: new Set(batches.flatMap(batch => batch.edges)),
  }), [batches]);
}

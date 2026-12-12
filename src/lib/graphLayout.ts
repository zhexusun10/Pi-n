import type { GraphEdge } from "../types";

export const NODE_WIDTH = 260;
export const PADDING_X = 160;
const COLUMN_PITCH = 300;
const FLOW_GAP = 160;
const LANE_PITCH = 18;
const LANE_INSET = 32;
const INNER_LANE_LIMIT = FLOW_GAP / 2 - 8;

type FlowRows = Map<number, string[]>;
type Flow = { minX: number; maxX: number; first: boolean; last: boolean };
// Only the shared publication card has no flow of its own.
type Column = { x: number; flow?: Flow; flowRow?: number; leftmost?: boolean; rightmost?: boolean };
export type GraphPosition = Column & { y: number; layer: number };

/** Group by dependency connectivity, not by root: several roots can join later.
 * Keep the original batch numbers, including gaps, and use first appearance in
 * the plan for stable left-to-right order. Feedback never changes scheduling. */
function orderGraphFlows(layers: string[][], edges: readonly GraphEdge[]): FlowRows[] {
  const layerOf = new Map<string, number>();
  const incoming = new Map<string, string[]>();
  const outgoing = new Map<string, string[]>();
  layers.forEach((layer, i) => layer.forEach(id => {
    layerOf.set(id, i);
    incoming.set(id, []);
    outgoing.set(id, []);
  }));
  for (const { from, to, feedback } of edges) {
    if (feedback || !layerOf.has(from) || !layerOf.has(to)) continue;
    incoming.get(to)!.push(from);
    outgoing.get(from)!.push(to);
  }

  const flows: FlowRows[] = [];
  const flowOf = new Map<string, FlowRows>();
  // Unconnected cards (common while streaming a plan) share one compact block.
  const isolated: FlowRows = new Map();
  for (const [id, layer] of layerOf) {
    let rows = flowOf.get(id);
    if (!rows) {
      rows = incoming.get(id)!.length || outgoing.get(id)!.length ? new Map() : isolated;
      if (!rows.size) flows.push(rows);
      const connected = new Set([id]);
      for (const node of connected) {
        flowOf.set(node, rows);
        for (const parent of incoming.get(node)!) connected.add(parent);
        for (const child of outgoing.get(node)!) connected.add(child);
      }
    }
    const row = rows.get(layer);
    if (row) row.push(id); else rows.set(layer, [id]);
  }

  // Two median sweeps within each flow. Indexes are local to the row so a
  // wider neighboring flow can't shuffle siblings or break a tie.
  const indexes = new Map<string, number>();
  const original = new Map<string, number>();
  const sweep = (row: string[], neighbors: Map<string, string[]>, direction: -1 | 1) => {
    if (row.length < 2) return;
    const scores = new Map<string, number>();
    for (const id of row) {
      const values = neighbors.get(id)!
        .filter(other => (layerOf.get(other)! - layerOf.get(id)!) * direction > 0)
        .map(other => indexes.get(other)!).sort((a, b) => a - b);
      if (!values.length) values.push(indexes.get(id)!);
      const mid = Math.floor(values.length / 2);
      scores.set(id, values.length % 2 ? values[mid] : (values[mid - 1] + values[mid]) / 2);
    }
    row.sort((a, b) => scores.get(a)! - scores.get(b)! || original.get(a)! - original.get(b)!);
    row.forEach((id, index) => indexes.set(id, index));
  };
  for (const flow of flows) {
    const rows = [...flow.values()];
    for (const row of rows) row.forEach((id, i) => { indexes.set(id, i); original.set(id, i); });
    for (let pass = 0; pass < 2; pass++) {
      for (let i = 1; i < rows.length; i++) sweep(rows[i], incoming, -1);
      for (let i = rows.length - 2; i >= 0; i--) sweep(rows[i], outgoing, 1);
    }
  }
  return flows;
}

/** Center each flow on its widest row rather than recentering the entire batch. */
export function layoutGraphColumns(layers: string[][], edges: readonly GraphEdge[]) {
  const flows = orderGraphFlows(layers, edges);
  const widths = flows.map(rows => {
    const widest = Math.max(...Array.from(rows.values(), row => row.length));
    return NODE_WIDTH + (widest - 1) * COLUMN_PITCH;
  });
  const width = widths.reduce((sum, w) => sum + w, 0) + Math.max(0, flows.length - 1) * FLOW_GAP;
  const columns = new Map<string, Column>();
  const ordered = layers.map(() => [] as string[]);
  let x = PADDING_X + (NODE_WIDTH - width) / 2;
  flows.forEach((rows, index) => {
    const flow = { minX: x, maxX: x + widths[index], first: index === 0, last: index === flows.length - 1 };
    let flowRow = 0;
    for (const [layer, row] of rows) {
      const start = x + (widths[index] - NODE_WIDTH - (row.length - 1) * COLUMN_PITCH) / 2;
      row.forEach((id, i) => {
        columns.set(id, { x: start + i * COLUMN_PITCH, flow, flowRow, leftmost: i === 0, rightmost: i === row.length - 1 });
        ordered[layer].push(id);
      });
      flowRow++;
    }
    x = flow.maxX + FLOW_GAP;
  });
  return { columns, layers: ordered };
}

type Route = { sourceHandle: string; targetHandle: string; routeX?: number; routeSide?: string };
type Link = { id: string; from?: GraphPosition; to?: GraphPosition; feedback?: boolean };

/** Each side owns half the gap to its neighbor. Collect lanes before spacing
 * them so even dense feedback or long-range dependencies stay in that half. */
export function routeGraphEdges(links: Link[], publication?: GraphPosition) {
  const routing = new Map<string, Route>();
  const lanes = new Map<number, { direction: number; outside: boolean; routes: Route[] }>();
  for (const { id, from, to, feedback } of links) {
    const route: Route = { sourceHandle: "bottom", targetHandle: "top" };
    routing.set(id, route);
    if (!from || !to || (!feedback && to.layer - from.layer <= 1)) continue;
    const flow = from.flow ?? to.flow;
    if (!flow) continue;
    const crossesPublication = publication && Math.min(from.layer, to.layer) < publication.layer &&
      publication.layer < Math.max(from.layer, to.layer);
    // A row inserted for another flow's Merger doesn't block a straight line.
    if (!feedback && from.x === to.x && from.flowRow !== undefined && to.flowRow === from.flowRow + 1 &&
        (!crossesPublication || Math.abs(publication.x - from.x) > NODE_WIDTH / 2)) continue;

    let right = from.x + to.x + NODE_WIDTH > flow.minX + flow.maxX;
    // A publication can be shared across flows. Keep the vertical run beside
    // the task, with the horizontal span on the publication's dedicated row.
    if (Math.min(from.x, to.x) < flow.minX) right = true;
    if (Math.max(from.x, to.x) + NODE_WIDTH > flow.maxX) right = false;
    if (crossesPublication) {
      const left = publication.x, end = left + NODE_WIDTH;
      if (left < flow.maxX + INNER_LANE_LIMIT && end > flow.maxX) right = false;
      if (left < flow.minX && end > flow.minX - INNER_LANE_LIMIT) right = true;
    }
    const side = right ? "right" : "left";
    const outer = right ? "rightmost" : "leftmost";
    if (feedback && from[outer] && to[outer]) {
      route.sourceHandle = `${side}-source`;
      route.targetHandle = `${side}-target`;
      route.routeSide = side;
    }
    const boundary = right ? flow.maxX : flow.minX;
    const lane = lanes.get(boundary) ?? { direction: right ? 1 : -1, outside: right ? flow.last : flow.first, routes: [] };
    lane.routes.push(route);
    lanes.set(boundary, lane);
  }
  for (const [boundary, { direction, outside, routes }] of lanes) {
    const spacing = outside ? LANE_PITCH : Math.min(LANE_PITCH, (INNER_LANE_LIMIT - LANE_INSET) / Math.max(1, routes.length - 1));
    const inset = outside ? 48 : LANE_INSET;
    routes.forEach((route, i) => { route.routeX = boundary + direction * (inset + i * spacing); });
  }
  return routing;
}

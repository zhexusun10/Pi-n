import type { Snapshot, PlanRouteType, PlanMode } from "../types";

export function deduceRouteType(snap: Snapshot): PlanRouteType {
  if (snap.planType === "graph" || snap.planType === "serial") return snap.planType;
  // An incomplete recovery must not erase an already committed route.
  for (let index = (snap.events?.length ?? 0) - 1; index >= 0; index--) {
    const event = snap.events[index];
    if (event.type === "routed" && (event.plan_type === "graph" || event.plan_type === "serial")) return event.plan_type;
  }
  if (snap.planning?.planType === "graph" || snap.planning?.planType === "serial") return snap.planning.planType;
  // A newly created Run may still be waiting for its routing decision.
  return "undecided";
}

export function resolveRunRouteType({
  runId,
  activeRunId,
  activeRouteType,
  cachedSnapshot,
  runMode,
}: {
  runId: string;
  activeRunId?: string;
  activeRouteType?: PlanRouteType;
  cachedSnapshot?: Snapshot;
  runMode?: PlanMode;
}): PlanRouteType {
  if (runId && runId === activeRunId && activeRouteType && activeRouteType !== "undecided") {
    return activeRouteType;
  }
  if (cachedSnapshot) {
    const deduced = deduceRouteType(cachedSnapshot);
    if (deduced !== "undecided") return deduced;
  }
  if (runMode === "serial" || runMode === "graph") {
    return runMode;
  }
  return "undecided";
}



import { useCallback, useEffect, useRef, useState } from "react";
import { useFrameBatchedState } from "../../hooks/useFrameBatchedState";
import { useGraphElements } from "../../hooks/useGraphElements";
import { useStartupPlannerRecovery } from "../../hooks/useStartupPlannerRecovery";
import { deduceRouteType } from "../../services/executionRoute";
import { initialPlannerStream, stopPlannerStream } from "../../services/plannerStream";
import { createPlanningRecovery } from "../../services/planningRecovery";
import { runtimeService } from "../../services/runtime";
import type { PlanMode, PlanRouteType, PlanningSummary, RuntimeActivity, Snapshot } from "../../types";
import type { RunOperations } from "../conversation/useRunOperations";

export function usePlannerSession(state: Snapshot, activity: RuntimeActivity[], operations: RunOperations, isInitialViewReady: boolean) {
  const { config, snapshots, busy, setError, foregroundGeneration, planningAbortControllerRef, index } = operations;
  const [goal, setGoal] = useState("");
  const [selected, setSelected] = useState<string>("");
  const [selectedMergerId, setSelectedMergerId] = useState<string>("");
  // A merger card is only meaningful together with its owning node selection.
  useEffect(() => {
    if (!selected) setSelectedMergerId("");
  }, [selected]);
  const [recentlyAddedEdgeIds, setRecentlyAddedEdgeIds] = useState<Set<string>>(new Set());
  // Newly created topology nodes keep a short-lived entrance class, mirroring
  // the edge entrance animation while the Planner streams its tools.
  const [recentlyAddedNodeNames, setRecentlyAddedNodeNames] = useState<Set<string>>(new Set());
  const pendingToolArgsRef = useRef<Map<string, any>>(new Map());
  const [isPlanning, setIsPlanning] = useState(false);
  const [failedPlanning, setFailedPlanning] = useState<PlanningSummary | null>(null);
  const [planningRecovery] = useState(() => createPlanningRecovery(runtimeService, summary => {
    setFailedPlanning(summary);
    // A newer failed attempt is the workspace's current outcome. Loading an
    // older graph must not hide it behind an automatically selected old node.
    if (summary) setSelected("");
  }));
  // The landing mode is a draft choice, not a saved preference.
  const [planMode, setPlanMode] = useState<PlanMode>("serial");
  const publishing = state.phase === "publishing" || state.phase === "merging";
  const publicationFailed = state.phase === "publication_failed";
  const active = publishing || publicationFailed ||
    Object.values(state.nodes).some((node) => node.status === "running" || node.status === "dirty") ||
    state.executions.some((item) => item.status === "running") ||
    (state.mergers ?? []).some((item) => item.status === "running");
  const liveWorkRef = useRef(false);
  // A Planner turn can outlive its starting snapshot: a tool result must not
  // replace the committed topology if execution resumed while it streamed.
  liveWorkRef.current = active || state.phase === "running";
  const persistedRunningPlanning = state.planning?.status === "running";
  const backendPlanning = state.phase === "planning" || persistedRunningPlanning;
  const isAgentWorking = active || isPlanning || backendPlanning;

  const [routeHint, setRouteType] = useState<PlanRouteType>("undecided");
  const { recoveredPlanning, detachPlanningRecovery } = useStartupPlannerRecovery({
    state, snapshots, recovery: planningRecovery, repository: config.repository, ready: isInitialViewReady, busy, isPlanning,
    onSelect(snapshot, switched) {
      if (switched) setSelected("");
      setGoal(snapshot.graph.originalGoal);
      setRouteType(deduceRouteType(snapshot));
      index.recordRunToWorkspace(snapshot.runId, config.repository);
    },
    onDiscover(summary) {
      const goal = summary.goal;
      if (goal) setGoal(previous => previous || goal);
      if (summary.planType && summary.planType !== "undecided") setRouteType(summary.planType);
    },
    onAttach(summary) {
      setError("");
      if (summary.runId && summary.runId !== state.runId) setSelected("");
    },
  });
  // A polled/restored snapshot can establish the route without an SSE routed
  // event. Do not leave the workbench stuck on the local initial hint.
  const routeType = routeHint === "undecided" ? deduceRouteType(state) : routeHint;
  const [plannerStream, setPlannerStream, queuePlannerStream] = useFrameBatchedState(initialPlannerStream);
  // Initial live planning carries its provisional Run identity.
  const transcriptRunId = state.runId || plannerStream.runId || recoveredPlanning?.runId || failedPlanning?.runId || state.planning?.runId || "";

  const detach = (repository: string) => {
    const scope = planningRecovery.begin(repository);
    // A detached SSE request continues on the backend, but cannot replace the
    // newly selected view or leave its old busy/planning flags behind.
    setIsPlanning(false);
    detachPlanningRecovery();
    setRecentlyAddedEdgeIds(new Set());
    setRecentlyAddedNodeNames(new Set());
    pendingToolArgsRef.current.clear();
    return scope;
  };

  const handleInterrupt = useCallback(async (targetNode?: string, executionId?: string, kind?: "node" | "merger") => {
    const generation = foregroundGeneration.current;
    if (!targetNode && planningAbortControllerRef.current) {
      planningAbortControllerRef.current.abort();
      planningAbortControllerRef.current = null;
    }
    try {
      // Prefer a durable identity when the provisional conversation has already
      // received one, so Stop can still address the intended Planner when more
      // than one Planner is running.
      const runId = [state.runId, plannerStream.runId]
        .find(id => id && !id.startsWith("pending-")) || state.runId || plannerStream.runId;
      const stoppingPlanner = !targetNode && routeType !== "serial" && (isPlanning || backendPlanning);
      // An initial Planner turn publishes its Run identity before the browser
      // sees it. The provisional id cannot address that service, so let the
      // backend pick the active Planner instead of failing the Stop lookup.
      const payload: Record<string, unknown> = runId && !(stoppingPlanner && runId.startsWith("pending-"))
        ? { runId }
        : {};
      if (targetNode) {
        payload.node = targetNode;
        if (executionId) payload.executionId = executionId;
      }
      // The Planner conversation owns only its planning turn. Stopping a node
      // conversation still interrupts that node; a run-wide pause remains the
      // topology control. Durable/live recovery can report the Planner without
      // the local stream flag, so include both sources.
      const action = kind === "merger" ? "stop_merger" : stoppingPlanner ? "stop_planner" : "stop";
      const stoppedSnapshot = await runtimeService.control(action, payload);
      if (stoppedSnapshot?.runId) {
        snapshots.commit(stoppedSnapshot, { holdDraft: !!planningAbortControllerRef.current });
      }
    } catch (e) {
      if (generation === foregroundGeneration.current) console.warn("Stop command failed:", e);
    }
    if (generation !== foregroundGeneration.current) return;
    if (!targetNode && isPlanning) {
      setIsPlanning(false);
      setPlannerStream(stopPlannerStream);
    }
  }, [backendPlanning, isPlanning, routeType, state.runId, plannerStream.runId, snapshots]);

  const { nodes, edges } = useGraphElements(
    state,
    selected,
    recentlyAddedEdgeIds,
    selectedMergerId,
    activity,
    recentlyAddedNodeNames,
  );

  return {
    goal, setGoal, planMode, setPlanMode, routeType, setRouteType, selected, setSelected, selectedMergerId, setSelectedMergerId,
    planningRecovery, recoveredPlanning, failedPlanning, isPlanning, setIsPlanning, liveWorkRef, pendingToolArgsRef,
    plannerStream, setPlannerStream, queuePlannerStream, setRecentlyAddedNodeNames, setRecentlyAddedEdgeIds,
    active, publishing, publicationFailed, backendPlanning, isAgentWorking, transcriptRunId, detach, handleInterrupt, nodes, edges,
  };
}

export type PlannerSession = ReturnType<typeof usePlannerSession>;

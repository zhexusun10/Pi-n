import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useFrameBatchedStore } from "../../hooks/useFrameBatchedState";
import { useStartupPlannerRecovery } from "../../hooks/useStartupPlannerRecovery";
import { graphWorkState } from "../../lib/runPhase";
import { deduceRouteType } from "../../services/executionRoute";
import { useCompileModeHidden } from "../../services/displayPreferences";
import { initialPlannerStream, stopPlannerStream } from "../../services/plannerStream";
import { createPlanningRecovery } from "../../services/planningRecovery";
import { runtimeService } from "../../services/runtime";
import type { PlanMode, PlanRouteType, PlanningSummary, Snapshot } from "../../types";
import type { RunOperations } from "../conversation/useRunOperations";

export function usePlannerSession(state: Snapshot, operations: RunOperations, isInitialViewReady: boolean) {
  const { config, snapshots, busy, setError, foregroundGeneration, planningAbortControllerRef, index } = operations;
  const [goal, setGoal] = useState("");
  const [selected, setSelected] = useState<string>("");
  const [selectedMergerId, setSelectedMergerId] = useState<string>("");
  // A merger card is only meaningful together with its owning node selection.
  useEffect(() => {
    if (!selected) setSelectedMergerId("");
  }, [selected]);
  const [isPlanning, setIsPlanning] = useState(false);
  const [failedPlanning, setFailedPlanning] = useState<PlanningSummary | null>(null);
  const [planningRecovery] = useState(() => createPlanningRecovery(runtimeService, summary => {
    setFailedPlanning(summary);
    // A newer failed attempt is the workspace's current outcome. Loading an
    // older graph must not hide it behind an automatically selected old node.
    if (summary) setSelected("");
  }));
  // The landing mode is a draft choice, not a saved preference.
  const [draftMode, setPlanMode] = useState<PlanMode>("serial");
  const hideCompileMode = useCompileModeHidden();
  const planMode = hideCompileMode ? "serial" : draftMode;
  useEffect(() => {
    if (hideCompileMode) setPlanMode("serial");
  }, [hideCompileMode]);
  const { active, publishing, publicationFailed, backendPlanning } = graphWorkState(state);
  const liveWorkRef = useRef(false);
  // A Planner turn can outlive its starting snapshot: a tool result must not
  // replace the committed topology if execution resumed while it streamed.
  liveWorkRef.current = active || state.phase === "running";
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
  // Preserve output even before the lazy workbench mounts. Only identity
  // changes affect navigation, polling and commands in the application shell.
  const stream = useFrameBatchedStore(initialPlannerStream);
  const { setState: setPlannerStream, queueState: queuePlannerStream } = stream;
  const plannerRunId = useSyncExternalStore(stream.subscribe, () => stream.getSnapshot().runId);
  const transcriptRunId = state.runId || plannerRunId || recoveredPlanning?.runId || failedPlanning?.runId || state.planning?.runId || "";

  const detach = (repository: string) => {
    const scope = planningRecovery.begin(repository);
    // A detached SSE request continues on the backend, but cannot replace the
    // newly selected view or leave its old busy/planning flags behind.
    setIsPlanning(false);
    detachPlanningRecovery();
    return scope;
  };

  const handleInterrupt = useCallback(async (targetNode?: string, executionId?: string, kind?: "node" | "merger") => {
    const generation = foregroundGeneration.current;
    // Aborting SSE can unlock the composer before the Stop RPC returns. A
    // follow-up in this same Run changes the turn, not the navigation generation.
    const turn = !targetNode && (isPlanning || backendPlanning) ? planningRecovery.capture() : null;
    if (!targetNode && planningAbortControllerRef.current) {
      planningAbortControllerRef.current.abort();
      planningAbortControllerRef.current = null;
    }
    try {
      // Prefer a durable identity when the provisional conversation has already
      // received one, so Stop can still address the intended Planner when more
      // than one Planner is running.
      const runId = [state.runId, plannerRunId]
        .find(id => id && !id.startsWith("pending-")) || state.runId || plannerRunId;
      const stoppingPlanner = !targetNode && routeType !== "serial" && (isPlanning || backendPlanning);
      // An initial Planner turn publishes its Run identity before the browser
      // sees it. The provisional id cannot address that service, so let the
      // backend pick the active Planner instead of failing the Stop lookup.
      const scopedRun = runId && !(stoppingPlanner && runId.startsWith("pending-")) ? runId : undefined;
      // The Planner conversation owns only its planning turn. Stopping a node
      // conversation still interrupts that node; a run-wide pause remains the
      // topology control. Durable/live recovery can report the Planner without
      // the local stream flag, so include both sources.
      if (kind === "merger" && (!targetNode || !executionId || !scopedRun)) return;
      const stoppedSnapshot = kind === "merger" && targetNode && executionId && scopedRun
        ? await runtimeService.control("stop_merger", { runId: scopedRun, node: targetNode, executionId })
        : await runtimeService.control(stoppingPlanner ? "stop_planner" : "stop", {
            runId: scopedRun, node: targetNode, executionId: targetNode ? executionId : undefined,
          });
      if (stoppedSnapshot?.runId) {
        if (turn && !planningRecovery.current(turn) && stoppedSnapshot.runId === snapshots.getView().runId) {
          // Reconcile against the current writer rather than publishing an old
          // turn's terminal status over its replacement.
          snapshots.push(stoppedSnapshot.runId);
        } else {
          snapshots.commit(stoppedSnapshot, { holdDraft: !!planningAbortControllerRef.current });
        }
      }
    } catch (e) {
      if (generation === foregroundGeneration.current) console.warn("Stop command failed:", e);
    }
    if (generation !== foregroundGeneration.current || !turn || !planningRecovery.current(turn)) return;
    if (isPlanning) {
      setIsPlanning(false);
      setPlannerStream(stopPlannerStream);
    }
  }, [backendPlanning, isPlanning, routeType, state.runId, plannerRunId, snapshots, setPlannerStream, planningRecovery]);

  return {
    goal, setGoal, planMode, setPlanMode, routeType, setRouteType, selected, setSelected, selectedMergerId, setSelectedMergerId,
    planningRecovery, recoveredPlanning, failedPlanning, isPlanning, setIsPlanning, liveWorkRef,
    stream, plannerRunId, setPlannerStream, queuePlannerStream,
    active, publishing, publicationFailed, backendPlanning, isAgentWorking, transcriptRunId, detach, handleInterrupt,
  };
}

export type PlannerSession = ReturnType<typeof usePlannerSession>;

import { useEffect, useState } from "react";
import type { usePlannerLifecycle } from "../../hooks/usePlannerLifecycle";
import { useStableCallback } from "../../hooks/useStableCallback";
import { t } from "../../i18n";
import { runtimeService } from "../../services/runtime";
import { subscribeHookRunChanges, subscribeRuntimeEventsStatus } from "../../services/runtimeEvents";
import type { PlanRouteType, Snapshot } from "../../types";
import type { ConversationIndex } from "../conversation/conversationIndex";
import type { RunOperations } from "../conversation/useRunOperations";

export function useAmbientHookRuns(repository: string, index: ConversationIndex, ready: boolean) {
  const [hookRuns, setHookRuns] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => {
    setHookRuns(new Set());
    if (!repository || !ready) return;
    let generation = 0;
    const refresh = async () => {
      const ticket = ++generation;
      try {
        const entries = await runtimeService.ambientHookRuns(repository);
        if (ticket !== generation) return;
        setHookRuns(index.recordHookRuns(repository, entries));
      } catch { /* Reconcile on reconnect or when the workspace regains focus. */ }
    };
    void refresh();
    const unsubscribe = subscribeHookRunChanges(refresh);
    const stopStatus = subscribeRuntimeEventsStatus(status => { if (status.connected) void refresh(); });
    window.addEventListener("focus", refresh);
    return () => { generation++; unsubscribe(); stopStatus(); window.removeEventListener("focus", refresh); };
  }, [repository, ready, index]);
  return hookRuns;
}

export function useAmbientHookAuthor(state: Snapshot, setError: RunOperations["setError"], routeType: PlanRouteType,
  startPlanGoal: ReturnType<typeof usePlannerLifecycle>["startPlanGoal"], send: (prompt: string) => boolean | Promise<boolean>) {
  return useStableCallback((prompt: string, sourceRunId?: string, options?: { preserveLandingDraft: boolean }) => {
    if (sourceRunId && sourceRunId !== state.runId) return false;
    if (sourceRunId && (state.planType ?? routeType) === "serial") {
      if (!state.graph.nodes.length || sourceRunId.startsWith("pending-")) {
        setError(t("Direct 会话正在启动，请稍后再提交 Hook。"));
        return false;
      }
      return send(prompt);
    }
    if (!sourceRunId) return startPlanGoal(prompt, options, "serial", undefined, true).accepted;
    // Compile hands off to a new Direct, not the home composer. Keep the
    // original slash draft until the backend confirms a durable Run identity.
    return new Promise<boolean>(resolve => {
      const { completion } = startPlanGoal(prompt, {
        preserveLandingDraft: true, onRunStarted: () => resolve(true),
      }, "serial", undefined, true);
      void completion.then(() => resolve(false));
    });
  });
}

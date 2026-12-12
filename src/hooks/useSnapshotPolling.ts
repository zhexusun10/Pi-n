import { useLayoutEffect, useRef } from "react";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import { startSnapshotPolling } from "../services/snapshotPolling";

const none: readonly string[] = [];

/** Changing foreground or sidebar membership updates priorities, not the lifetime
 * of the SSE subscriptions and outstanding reads. */
export function useSnapshotPolling(store: RunSnapshotStore, runIds: string[], viewedRunId: string,
  viewedPhase: string, viewedHasActiveExecutions = false, heldRunId = "", enabled = true,
  workingRunIds: readonly string[] = none, hiddenNotifications = false) {
  const scheduler = useRef<ReturnType<typeof startSnapshotPolling> | null>(null);
  useLayoutEffect(() => {
    if (!enabled) return;
    const current = startSnapshotPolling(store);
    scheduler.current = current;
    return () => {
      scheduler.current = null;
      current.stop();
    };
  }, [store, enabled]);

  useLayoutEffect(() => {
    scheduler.current?.update({
      runIds, viewedRunId, viewedPhase, viewedHasActiveExecutions, heldRunId, workingRunIds, hiddenNotifications,
    });
  }, [store, enabled, runIds, viewedRunId, viewedPhase, viewedHasActiveExecutions, heldRunId, workingRunIds, hiddenNotifications]);
}

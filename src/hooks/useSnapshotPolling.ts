import { useEffect, useRef } from "react";
import { RunNotFoundError, runtimeService } from "../services/runtime";
import { ApiRequestError } from "../services/apiClient";
import { startVisibilityPolling } from "../services/visibilityPolling";
import { isRuntimeEventsConnected, RUNTIME_EVENTS_WATCHDOG_MS, subscribeRuntimeEventsStatus, subscribeSettledOutputs, subscribeSnapshotChanges } from "../services/runtimeEvents";
import { mapWithConcurrency } from "../services/boundedRequests";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import { runHasLiveWork } from "../lib/runPhase";

const livePhases = new Set(["planning", "running", "awaiting_approval", "publishing", "merging", "launching_result", "paused", "needs_attention"]);

/** Schedule reads, not state transitions. Visible, hidden and push-triggered reads
 * all use the same Run ticket, delta base, and commit path. */
export function useSnapshotPolling(store: RunSnapshotStore, runIds: string[], viewedRunId: string,
  viewedPhase: string, viewedHasActiveExecutions = false, heldRunId = "", enabled = true,
  workingRunIds: readonly string[] = [], hiddenNotifications = false) {
  const held = useRef(heldRunId);
  held.current = heldRunId;
  const working = useRef(new Set<string>());
  working.current = new Set(workingRunIds);
  const wake = useRef<(id: string) => void>(() => {});
  const earlyPushes = useRef(new Map<string, string | undefined>());
  // A navigation can replace both polling lanes while the index read is in
  // flight. Keep the reconciliation obligation until a read actually finishes.
  const reconnectPending = useRef(false);

  useEffect(() => {
    if (!enabled) return;
    const abort = new AbortController();
    const ids = [...new Set([viewedRunId, ...runIds].filter(id => id && !id.startsWith("pending-")))];
    if (!ids.length && !viewedRunId) ids.push("");
    const retained = new Set(ids);
    for (const [id, version] of earlyPushes.current) if (retained.has(id)) {
      store.push(id, version);
      earlyPushes.current.delete(id);
    }
    const available = (id: string) => !store.isDeleted(id) && !store.status(id).suspended;
    const active = (id: string) => {
      const { phase, writer, activity } = store.status(id);
      return (!!id && !phase) || writer || activity.length > 0 || working.current.has(id) || runHasLiveWork(phase);
    };
    const lane = (foreground: boolean) => ids.filter(id => (id === viewedRunId) === foreground && available(id));
    const nextDelay = (foreground: boolean) => {
      const targets = lane(foreground);
      if (document.hidden) return hiddenNotifications && targets.some(id => working.current.has(id)) ? 2500 : Infinity;
      const now = performance.now();
      let deferred = Infinity;
      const ready = targets.filter(id => {
        const { retryAt } = store.status(id);
        if (retryAt <= now) return true;
        deferred = Math.min(deferred, retryAt - now);
        return false;
      });
      if (!ready.length) return deferred;
      if (ready.some(id => store.status(id).pending)) return Math.min(50, deferred);
      const hasActive = ready.some(id => active(id) || (foreground && store.status(id).phase === "needs_attention"));
      const cadence = isRuntimeEventsConnected()
        ? hasActive ? RUNTIME_EVENTS_WATCHDOG_MS : foreground ? 10_000 : 30_000
        : hasActive ? 750 : 2500;
      return Math.min(cadence, deferred);
    };
    const poll = async (foreground: boolean) => {
      const now = performance.now();
      const targets = lane(foreground).filter(id => {
        const { pending, phase, retryAt } = store.status(id);
        if (now < retryAt) return false;
        if (document.hidden) return hiddenNotifications && working.current.has(id);
        return pending || foreground || active(id) || (!isRuntimeEventsConnected() && livePhases.has(phase));
      });
      // Reserve one slot for the foreground, even when a background batch stalls.
      await mapWithConcurrency(targets, foreground ? 1 : 3, async id => {
        if (abort.signal.aborted) return;
        const ticket = store.beginPoll(id);
        if (!ticket) return;
        try {
          const result = await runtimeService.snapshotIfChanged(ticket.version, abort.signal, id || undefined, ticket.base?.snapshot);
          if (!abort.signal.aborted) store.finishPoll(ticket, result, held.current);
        } catch (error) {
          if (abort.signal.aborted || !store.current(ticket)) return;
          if (error instanceof RunNotFoundError) {
            // A missing poll target is dormant until a successful explicit open
            // or authoritative status. Only a confirmed user deletion is permanent.
            store.suspend(id);
          } else {
            store.failPoll(ticket);
            console.warn("Snapshot poll error:", id, error);
          }
        }
      });
      return abort.signal.aborted ? null : nextDelay(foreground);
    };
    const startLane = (foreground: boolean) => {
      const now = performance.now();
      const pending = lane(foreground).some(id => {
        const status = store.status(id);
        return status.pending && status.retryAt <= now;
      });
      return startVisibilityPolling(() => poll(foreground), pending ? 0 : nextDelay(foreground), document,
        hiddenNotifications ? 2500 : Infinity);
    };
    const front = startLane(true), back = startLane(false);
    const wakeRun = (id: string) => { if (retained.has(id)) (id === viewedRunId ? front : back).wake(); };
    wake.current = wakeRun;
    const unsubscribeWake = store.onWake(wakeRun);
    const push = (id: string, version?: string) => {
      if (!retained.has(id)) {
        // A push can precede the index entry. Bound these hints without
        // allocating permanent Run shards for arbitrary unknown identities.
        earlyPushes.current.delete(id);
        earlyPushes.current.set(id, version);
        if (earlyPushes.current.size > 64) earlyPushes.current.delete(earlyPushes.current.keys().next().value!);
        return;
      }
      store.push(id, version, held.current === id);
    };
    const unsubscribeSnapshot = subscribeSnapshotChanges(event => push(event.runId || viewedRunId, event.version));
    const unsubscribeOutput = subscribeSettledOutputs(event => { if (event.runId) push(event.runId); });
    let checking = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const reconcile = async () => {
      if (checking || abort.signal.aborted || document.hidden) return;
      clearTimeout(retry);
      reconnectPending.current = false;
      // Include pending reads: an in-flight poll may have captured the old
      // state before disconnect and must not acknowledge a missed change.
      const idle = ids.filter(id => id && id !== viewedRunId && available(id) && !active(id) && store.knownSequence(id) >= 0);
      if (!idle.length) return;
      checking = true;
      try {
        const revisions = await runtimeService.conversationRevisions(idle, abort.signal);
        if (abort.signal.aborted) return;
        idle.forEach((id, i) => {
          // Missing IDs need the usual authoritative lookup, not local deletion.
          // Never consume a push or advance a cursor based on the index alone.
          const sequence = revisions[i];
          if (available(id) && (sequence === null || sequence > store.knownSequence(id))) store.push(id);
        });
      } catch (error) {
        if (abort.signal.aborted) return;
        if (error instanceof ApiRequestError && error.code === "UNKNOWN_COMMAND") {
          // Compatibility with a backend predating the revision index.
          for (const id of idle) if (available(id)) store.push(id);
          return;
        }
        // A transient outage must not fan out into one failing request per Run.
        reconnectPending.current = true;
        retry = setTimeout(reconcile, RUNTIME_EVENTS_WATCHDOG_MS);
        return;
      } finally {
        checking = false;
      }
      if (reconnectPending.current) void reconcile();
    };
    const unsubscribeStatus = subscribeRuntimeEventsStatus(status => {
      if (status.connected && (status.reconnected || ids.some(active))) {
        for (const id of ids) {
          if (!available(id)) continue;
          if (id === viewedRunId || active(id) || (status.reconnected && store.knownSequence(id) < 0)) store.push(id);
        }
        if (status.reconnected) {
          reconnectPending.current = true;
          void reconcile();
        }
      }
      front.wake(); back.wake();
    });
    if (reconnectPending.current) void reconcile();
    return () => {
      if (checking) reconnectPending.current = true;
      clearTimeout(retry);
      abort.abort(); front(); back();
      unsubscribeWake(); unsubscribeSnapshot(); unsubscribeOutput(); unsubscribeStatus();
      wake.current = () => {};
      // Unacknowledged pushes stay in their Run shard across resubscription.
    };
  }, [store, runIds, viewedRunId, enabled, hiddenNotifications]);
  useEffect(() => { if (enabled) wake.current(viewedRunId); }, [enabled, viewedRunId, viewedPhase, viewedHasActiveExecutions]);
  useEffect(() => {
    if (enabled && hiddenNotifications && document.hidden) working.current.forEach(id => wake.current(id));
  }, [enabled, hiddenNotifications, workingRunIds]);
}

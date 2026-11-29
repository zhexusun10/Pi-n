import { t } from "../i18n";
import { useEffect, useMemo, useRef, type RefObject } from "react";
import { runtimeService } from "../services/runtime";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import { isTauriDesktop } from "../services/apiBase";
import { runHasLiveWork } from "../lib/runPhase";
import { useCompletionNotificationSound } from "../services/displayPreferences";
import {
  formatNotificationBody, isCompletionNotificationPhase, isWindowUnfocused, resolveFinalAgentOutput,
  sendCompletionNotification,
} from "../services/completionNotifications";
import type { RunIndicator } from "../services/runIndicators";

interface NotificationOptions {
  store: RunSnapshotStore;
  runLabels: Record<string, string>;
  runIndicators: Record<string, RunIndicator>;
  completionNotifications: boolean;
  openNotificationRunRef: RefObject<(runId: string) => void>;
}

export function useRunCompletionNotifications({
  store, runLabels, runIndicators, completionNotifications, openNotificationRunRef,
}: NotificationOptions) {
  const sound = useCompletionNotificationSound();
  const preferences = useRef({ sound, runLabels, completionNotifications });
  preferences.current = { sound, runLabels, completionNotifications };
  const pending = useRef(new Map<string, AbortController>());
  useEffect(() => {
    let previous = store.indicators.get();
    // Subscribe to transitions, not renders: a fast turn can start and finish
    // in the same React batch and still needs its own completion notification.
    const unsubscribe = store.indicators.subscribe(() => {
      const indicators = store.indicators.get();
      const before = previous;
      previous = indicators;
      for (const [id, controller] of pending.current) {
        if (!indicators[id] || indicators[id].working) {
          controller.abort();
          pending.current.delete(id);
        }
      }
      if (!preferences.current.completionNotifications || (!isTauriDesktop() && !isWindowUnfocused())) return;
      for (const [runId, { working }] of Object.entries(indicators)) {
        if (working || !before[runId]?.working || !runId || runId.startsWith("pending-") || store.isDeleted(runId)) continue;
        pending.current.get(runId)?.abort();
        const controller = new AbortController();
        pending.current.set(runId, controller);
        const current = () => !controller.signal.aborted && pending.current.get(runId) === controller &&
          !store.isDeleted(runId) && preferences.current.completionNotifications;
        void (async () => {
          try {
            // Terminal handlers can end their local work token immediately
            // before committing the final snapshot in the same call stack.
            await Promise.resolve();
            if (!current()) return;
            const phase = store.indicators.get()[runId]?.phase;
            const cached = store.latest(runId);
            if (!phase || !isCompletionNotificationPhase(phase, cached)) return;
            let snapshot = cached;
            if (!snapshot || snapshot.phase !== phase || runHasLiveWork(snapshot.phase, snapshot)) {
              const since = store.capture();
              const fresh = await runtimeService.snapshotForRun(runId, controller.signal).catch(() => null);
              if (!current()) return;
              if (fresh) snapshot = store.commit(fresh, { since, view: "background" }) ? fresh : store.latest(runId);
            }
            const effectivePhase = snapshot?.phase ?? phase;
            if (!current() || !isCompletionNotificationPhase(effectivePhase, snapshot)) return;
            const finalOutput = await resolveFinalAgentOutput(runId, snapshot ?? null, undefined, controller.signal);
            if (!current() || store.indicators.get()[runId]?.working) return;
            const fallback = effectivePhase === "awaiting_approval" ? t("方案已生成，等待确认。") : t("对话已完成");
            const title = preferences.current.runLabels[runId] || snapshot?.title || snapshot?.graph.originalGoal || "Pi^n";
            await sendCompletionNotification({ title: formatNotificationBody(title, 80) || "Pi^n", body: finalOutput || fallback,
              runId, sound: preferences.current.sound, onClick: id => { if (id) openNotificationRunRef.current(id); } });
          } catch (error) {
            if (current()) console.warn("Failed to deliver completion notification:", runId, error);
          } finally {
            if (pending.current.get(runId) === controller) pending.current.delete(runId);
          }
        })();
      }
    });
    return () => {
      unsubscribe();
      pending.current.forEach(controller => controller.abort());
      pending.current.clear();
    };
  }, [store, openNotificationRunRef]);
  useEffect(() => {
    if (!completionNotifications) {
      pending.current.forEach(controller => controller.abort());
      pending.current.clear();
    }
  }, [completionNotifications]);

  const key = Object.entries(runIndicators).filter(([id, indicator]) => indicator.working && id && !id.startsWith("pending-") && !store.isDeleted(id))
    .map(([id]) => id).sort().join("\u0000");
  return useMemo(() => key ? key.split("\u0000") : [], [key]);
}

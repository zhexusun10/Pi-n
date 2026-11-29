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
  const previous = useRef<Record<string, RunIndicator>>({});
  useEffect(() => {
    const before = previous.current;
    previous.current = runIndicators;
    if (!completionNotifications || (!isTauriDesktop() && !isWindowUnfocused())) return;
    for (const [runId, { phase, working }] of Object.entries(runIndicators)) {
      if (working || !before[runId]?.working || !runId || runId.startsWith("pending-") || store.isDeleted(runId)) continue;
      const cached = store.latest(runId);
      if (!isCompletionNotificationPhase(phase, cached)) continue;
      void (async () => {
        try {
          let snapshot = cached;
          if (!snapshot || snapshot.phase !== phase || runHasLiveWork(snapshot.phase, snapshot)) {
            const since = store.capture();
            const fresh = await runtimeService.snapshotForRun(runId).catch(() => null);
            if (fresh) snapshot = store.commit(fresh, { since, view: "background" }) ? fresh : store.latest(runId);
          }
          const effectivePhase = snapshot?.phase ?? phase;
          if (store.isDeleted(runId) || !isCompletionNotificationPhase(effectivePhase, snapshot)) return;
          const finalOutput = await resolveFinalAgentOutput(runId, snapshot ?? null);
          if (store.isDeleted(runId) || previous.current[runId]?.working || !preferences.current.completionNotifications) return;
          const fallback = effectivePhase === "awaiting_approval" ? t("方案已生成，等待确认。") : t("对话已完成");
          const title = preferences.current.runLabels[runId] || snapshot?.title || snapshot?.graph.originalGoal || "Pi^n";
          await sendCompletionNotification({ title: formatNotificationBody(title, 80) || "Pi^n", body: finalOutput || fallback,
            runId, sound: preferences.current.sound, onClick: id => { if (id) openNotificationRunRef.current(id); } });
        } catch (error) { console.warn("Failed to deliver completion notification:", runId, error); }
      })();
    }
  }, [store, runIndicators, completionNotifications, openNotificationRunRef]);

  const key = Object.entries(runIndicators).filter(([id, indicator]) => indicator.working && id && !id.startsWith("pending-") && !store.isDeleted(id))
    .map(([id]) => id).sort().join("\u0000");
  return useMemo(() => key ? key.split("\u0000") : [], [key]);
}

import { t } from "../i18n";
import { useEffect, useMemo, useRef } from "react";
import { type Snapshot } from "../types";
import { runtimeService } from "../services/runtime";
import { isTauriDesktop } from "../services/apiBase";
import { runHasLiveWork } from "../lib/runPhase";
import { useCompletionNotificationSound } from "../services/displayPreferences";
import {
  formatNotificationBody, isCompletionNotificationPhase, isWindowUnfocused, resolveFinalAgentOutput,
  sendCompletionNotification,
} from "../services/completionNotifications";
import type { RefObject } from "react";
import type { RunIndicator } from "./useRunIndicators";

interface NotificationOptions {
  state: Snapshot;
  runLabels: Record<string, string>;
  runIndicators: Record<string, RunIndicator>;
  completionNotifications: boolean;
  isBootstrapReady: boolean;
  deletedRunIdsRef: RefObject<Set<string>>;
  latestSnapshotsRef: RefObject<Map<string, Snapshot>>;
  rememberLatestSnapshot: (snapshot: Snapshot) => boolean;
  openNotificationRunRef: RefObject<(runId: string) => void>;
  observePolledSnapshot: (snapshot: Snapshot) => void;
}

export function useRunCompletionNotifications({
  state, runLabels, runIndicators, completionNotifications, isBootstrapReady, deletedRunIdsRef,
  latestSnapshotsRef, rememberLatestSnapshot, openNotificationRunRef, observePolledSnapshot,
}: NotificationOptions) {
  const completionNotificationSound = useCompletionNotificationSound();
  const completionNotificationSoundRef = useRef(completionNotificationSound);
  completionNotificationSoundRef.current = completionNotificationSound;
  const prevRunWorkingRef = useRef(new Map<string, boolean>());
  const runLabelsRef = useRef(runLabels);
  runLabelsRef.current = runLabels;
  const viewedSnapshotRef = useRef(state);
  viewedSnapshotRef.current = state;

  useEffect(() => {
    const prevMap = prevRunWorkingRef.current;
    const completedRuns: Array<{ runId: string; phase: string }> = [];

    for (const [runId, indicator] of Object.entries(runIndicators)) {
      if (!runId || runId.startsWith("pending-")) continue;
      const wasWorking = prevMap.get(runId) === true;
      const nowWorking = Boolean(indicator.working);
      prevMap.set(runId, nowWorking);
      if (wasWorking && !nowWorking) {
        completedRuns.push({ runId, phase: indicator.phase });
      }
    }
    for (const existingId of prevMap.keys()) {
      if (!(existingId in runIndicators)) {
        prevMap.delete(existingId);
      }
    }

    if (!completionNotifications || completedRuns.length === 0) return;
    // In browser mode, skip output reads immediately while the tab is focused.
    // In Tauri desktop, the native Rust command checks authoritative OS focus.
    if (!isTauriDesktop() && !isWindowUnfocused()) return;

    for (const { runId, phase } of completedRuns) {
      if (deletedRunIdsRef.current.has(runId)) continue;
      const cached =
        latestSnapshotsRef.current.get(runId)
        ?? (viewedSnapshotRef.current.runId === runId ? viewedSnapshotRef.current : null)
        ?? null;
      if (!isCompletionNotificationPhase(phase, cached)) continue;

      void (async () => {
        try {
          let snapshot = cached;
          if (!snapshot || snapshot.phase !== phase || runHasLiveWork(snapshot.phase, snapshot)) {
            const fresh = await runtimeService.snapshotForRun(runId).catch(() => null);
            if (fresh && !deletedRunIdsRef.current.has(runId)) {
              rememberLatestSnapshot(fresh);
              snapshot = fresh;
            }
          }
          const effectivePhase = snapshot?.phase ?? phase;
          if (!isCompletionNotificationPhase(effectivePhase, snapshot)) return;
          const finalOutput = await resolveFinalAgentOutput(runId, snapshot);
          const fallbackBody = effectivePhase === "awaiting_approval"
            ? t("方案已生成，等待确认。")
            : t("对话已完成");
          const rawTitle =
            runLabelsRef.current[runId]
            || snapshot?.title
            || snapshot?.graph?.originalGoal
            || "Pi^n";
          const title = formatNotificationBody(rawTitle, 80) || "Pi^n";
          await sendCompletionNotification({
            title,
            body: finalOutput || fallbackBody,
            runId,
            sound: completionNotificationSoundRef.current,
            onClick: (clickedRunId) => {
              if (clickedRunId) openNotificationRunRef.current(clickedRunId);
            },
          });
        } catch (error) {
          console.warn("Failed to deliver completion notification:", runId, error);
        }
      })();
    }
  }, [runIndicators, completionNotifications, rememberLatestSnapshot]);

  const activeNotificationRunIdsKey = useMemo(
    () => Object.entries(runIndicators)
      .filter(([id, indicator]) => indicator.working && !!id && !id.startsWith("pending-"))
      .map(([id]) => id)
      .sort()
      .join("\u0000"),
    [runIndicators],
  );

  // Regular snapshot polling and SSE pause while the document is hidden
  // (e.g. macOS window hidden on close, minimized, or another Space). While
  // completion notifications are enabled and a conversation is still working,
  // check only those active runs on a light cadence so completions still fire.
  useEffect(() => {
    if (!completionNotifications || !isBootstrapReady || !activeNotificationRunIdsKey) return;
    if (typeof document === "undefined") return;
    const ids = activeNotificationRunIdsKey.split("\u0000");
    const versions = new Map<string, string>();
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let inFlight = false;
    const controller = new AbortController();

    const clearTimer = () => {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    };

    const pollOnce = async () => {
      if (cancelled || !document.hidden || inFlight) return;
      inFlight = true;
      try {
        for (const id of ids) {
          if (cancelled || !document.hidden) break;
          try {
            const response = await runtimeService.snapshotIfChanged(
              versions.get(id) ?? null,
              controller.signal,
              id,
            );
            if (!cancelled && response.version) {
              versions.set(id, response.version);
            }
            if (!cancelled && response.snapshot?.runId === id) {
              observePolledSnapshot(response.snapshot);
            }
          } catch {
            // Transient failures retry on the next hidden poll tick.
          }
        }
      } finally {
        inFlight = false;
        if (!cancelled && document.hidden) {
          timer = setTimeout(() => { void pollOnce(); }, 2500);
        }
      }
    };

    const onVisibilityChange = () => {
      if (document.hidden) {
        clearTimer();
        timer = setTimeout(() => { void pollOnce(); }, 2500);
      } else {
        clearTimer();
      }
    };

    document.addEventListener("visibilitychange", onVisibilityChange);
    if (document.hidden) {
      timer = setTimeout(() => { void pollOnce(); }, 2500);
    }

    return () => {
      cancelled = true;
      clearTimer();
      document.removeEventListener("visibilitychange", onVisibilityChange);
      controller.abort();
    };
  }, [completionNotifications, isBootstrapReady, activeNotificationRunIdsKey, observePolledSnapshot]);

  return useMemo(
    () => (activeNotificationRunIdsKey ? activeNotificationRunIdsKey.split("\u0000") : []),
    [activeNotificationRunIdsKey],
  );
}

import { useCallback, useEffect, useRef, useState } from "react";
import { useStableCallback } from "./useStableCallback";
import { localizeError } from "../i18n";
import { runtimeService } from "../services/runtime";
import { startVisibilityPolling } from "../services/visibilityPolling";
import type { GitBranchStatus } from "../types";

export type BranchSyncOperation = "refresh" | "pull";

export interface WorkspaceBranchState {
  status: GitBranchStatus | null;
  busy: BranchSyncOperation | null;
  error: string;
  /** Refreshes local refs without fetching from a remote. */
  refreshLocal: () => void;
  /** Resolves with the new status, or null when the operation failed or was superseded. */
  sync: (operation: BranchSyncOperation) => Promise<{ status: GitBranchStatus | null } | null>;
}

// Last known status per workspace, so switching back shows the chip immediately
// instead of unmounting it until the next poll answers.
const lastStatus = new Map<string, GitBranchStatus>();
const POLL_INTERVAL_MS = 2_000;

function sameStatus(a: GitBranchStatus | null, b: GitBranchStatus | null): boolean {
  return a === b || (!!a && !!b && a.branch === b.branch && a.commit === b.commit &&
    a.upstream === b.upstream && a.ahead === b.ahead && a.behind === b.behind && a.defaultBranch === b.defaultBranch);
}

async function readLocalStatus(repository: string, signal: AbortSignal): Promise<GitBranchStatus | null> {
  const result = await runtimeService.repositoryStatus(repository, signal, true);
  return result.branchStatus ?? null;
}

/** Polls the branch status of one workspace; pass null to stay idle. */
export function useWorkspaceBranchStatus(repository: string | null): WorkspaceBranchState {
  const [entry, setEntry] = useState<{ repository: string | null; status: GitBranchStatus | null }>({ repository, status: null });
  // Never expose another workspace's status while this one is still loading.
  const status = repository === null ? null
    : entry.repository === repository ? entry.status : lastStatus.get(repository) ?? null;
  const setStatus = useCallback((next: GitBranchStatus | null) => {
    if (!repository) return;
    if (next) lastStatus.set(repository, next);
    else lastStatus.delete(repository);
    setEntry(previous => previous.repository === repository && sameStatus(previous.status, next)
      ? previous : { repository, status: next });
  }, [repository]);
  const [busy, setBusy] = useState<BranchSyncOperation | null>(null);
  const [error, setError] = useState("");
  const wake = useRef<() => void>(undefined);
  const refreshLocal = useCallback(() => {
    setError("");
    wake.current?.();
  }, []);
  const action = useRef<AbortController | null>(null);
  const revision = useRef(0);

  const sync = useCallback(async (operation: BranchSyncOperation, background = false) => {
    if (!repository || action.current) return null;
    setError("");
    const controller = new AbortController();
    action.current = controller;
    revision.current++;
    setBusy(operation);
    try {
      let target = status;
      if (operation === "refresh") {
        // Publish the local state before waiting on the remote. Fetch only the
        // upstream of the branch that is currently checked out.
        target = await readLocalStatus(repository, controller.signal);
        if (controller.signal.aborted) return null;
        setStatus(target);
      }
      if (!target?.branch || !target.upstream) return operation === "refresh" ? { status: target } : null;
      const next = await runtimeService.syncWorkspaceBranch(
        repository, target.branch, target.upstream, operation === "refresh" ? "fetch" : "pull", controller.signal,
      );
      if (controller.signal.aborted) return null;
      setStatus(next);
      return { status: next };
    } catch (cause) {
      if (controller.signal.aborted) return null;
      if (!background) setError(localizeError(cause));
      wake.current?.();
      return null;
    } finally {
      if (!controller.signal.aborted) {
        action.current = null;
        setBusy(null);
      }
    }
  }, [repository, status, setStatus]);

  // Consume one refresh on the first visible poll after launch or restore.
  // Workspace switches, normal focus events and timer ticks stay local-only.
  const refreshPending = useRef(true);
  const refreshOnOpen = useStableCallback(() => sync("refresh", true));
  useEffect(() => {
    setBusy(null);
    setError("");
    if (!repository) return;
    const controller = new AbortController();
    const onVisibilityChange = () => {
      if (!document.hidden && !action.current) refreshPending.current = true;
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    const polling = startVisibilityPolling(async () => {
      const since = revision.current;
      if (action.current) return POLL_INTERVAL_MS;
      if (refreshPending.current) {
        refreshPending.current = false;
        await refreshOnOpen();
        return POLL_INTERVAL_MS;
      }
      try {
        const next = await readLocalStatus(repository, controller.signal);
        if (!controller.signal.aborted && since === revision.current) setStatus(next);
      } catch { /* Keep the last status and retry on the next visible poll. */ }
      return POLL_INTERVAL_MS;
    });
    wake.current = polling.wake;
    window.addEventListener("focus", polling.wake);
    return () => {
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.removeEventListener("focus", polling.wake);
      controller.abort();
      action.current?.abort();
      action.current = null;
      polling();
      wake.current = undefined;
    };
  }, [repository, setStatus, refreshOnOpen]);

  return { status, busy, error, refreshLocal, sync };
}

/** Compact "↑1 2↓" ahead/behind summary; empty when in sync or unknown. */
export function branchAheadBehind(status: Pick<GitBranchStatus, "ahead" | "behind">): string {
  return [status.ahead && `↑${status.ahead}`, status.behind && `${status.behind}↓`].filter(Boolean).join(" ");
}

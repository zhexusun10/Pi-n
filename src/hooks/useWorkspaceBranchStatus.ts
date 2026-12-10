import { useCallback, useEffect, useRef, useState } from "react";
import { localizeError } from "../i18n";
import { runtimeService } from "../services/runtime";
import { startVisibilityPolling } from "../services/visibilityPolling";
import type { GitBranchStatus } from "../types";

export type BranchSyncOperation = "fetch" | "pull";

export interface WorkspaceBranchState {
  status: GitBranchStatus | null;
  busy: BranchSyncOperation | null;
  error: string;
  /** Resolves with the new status, or null when the operation failed or was superseded. */
  sync: (operation: BranchSyncOperation) => Promise<{ status: GitBranchStatus | null } | null>;
}

// Last known status per workspace, so switching back shows the chip immediately
// instead of unmounting it until the next poll answers.
const lastStatus = new Map<string, GitBranchStatus>();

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
    setEntry({ repository, status: next });
  }, [repository]);
  const [busy, setBusy] = useState<BranchSyncOperation | null>(null);
  const [error, setError] = useState("");
  const refresh = useRef<() => void>(undefined);
  const action = useRef<AbortController | null>(null);
  const revision = useRef(0);

  useEffect(() => {
    setBusy(null);
    setError("");
    if (!repository) return;
    const controller = new AbortController();
    const polling = startVisibilityPolling(async () => {
      const since = revision.current;
      if (action.current) return 60_000;
      let next: GitBranchStatus | null = null;
      try {
        const result = await runtimeService.repositoryStatus(repository, controller.signal, true);
        next = result.branchStatus ?? null;
      } catch { return 60_000; }
      if (!controller.signal.aborted && since === revision.current) setStatus(next);
      return 60_000;
    });
    refresh.current = polling.wake;
    window.addEventListener("focus", polling.wake);
    return () => {
      window.removeEventListener("focus", polling.wake);
      controller.abort();
      action.current?.abort();
      action.current = null;
      polling();
      refresh.current = undefined;
    };
  }, [repository, setStatus]);

  const sync = useCallback(async (operation: BranchSyncOperation) => {
    if (!repository || action.current) return null;
    setError("");
    const branch = status?.branch;
    const upstream = status?.upstream;
    if (!branch || !upstream) {
      refresh.current?.();
      return null;
    }
    const controller = new AbortController();
    action.current = controller;
    revision.current++;
    setBusy(operation);
    try {
      const next = await runtimeService.syncWorkspaceBranch(repository, branch, upstream, operation, controller.signal);
      if (controller.signal.aborted) return null;
      setStatus(next);
      return { status: next };
    } catch (cause) {
      if (controller.signal.aborted) return null;
      setError(localizeError(cause));
      refresh.current?.();
      return null;
    } finally {
      if (!controller.signal.aborted) {
        action.current = null;
        setBusy(null);
      }
    }
  }, [repository, status, setStatus]);

  return { status, busy, error, sync };
}

/** Compact "↑1 2↓" ahead/behind summary; empty when in sync or unknown. */
export function branchAheadBehind(status: Pick<GitBranchStatus, "ahead" | "behind">): string {
  return [status.ahead && `↑${status.ahead}`, status.behind && `${status.behind}↓`].filter(Boolean).join(" ");
}

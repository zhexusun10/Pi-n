import { useCallback, useRef, useState, type RefObject } from "react";
import { STORAGE_KEYS, writeStorageJson } from "../services/appStorage";
import { bindRunToWorkspace, promoteRunInWorkspace, workspaceKey, type WorkspaceRuns } from "../services/workspaceConversations";

export function useWorkspaceRunIndex(
  pinnedRunsRef: RefObject<Readonly<Record<string, unknown>>>,
  isDeleted: (id: string) => boolean,
) {
  // The backend provides the authoritative index after it validates the data directory.
  const [workspaceRuns, setWorkspaceRuns] = useState<WorkspaceRuns>({});
  const workspaceRunOrderRef = useRef<WorkspaceRuns>({});

  const syncWorkspaceRunOrder = useCallback((owner: string, ids: readonly string[], force = false) => {
    if (!owner) return;
    const previous = workspaceRunOrderRef.current[owner];
    if (!force && !previous) return;
    const durable = ids.filter(id => !id.startsWith("pending-"));
    if (previous?.length === durable.length && previous.every((id, index) => id === durable[index])) return;
    const next = { ...workspaceRunOrderRef.current, [owner]: durable };
    workspaceRunOrderRef.current = next;
    writeStorageJson(STORAGE_KEYS.workspaceRunOrder, next);
  }, []);

  const recordRunToWorkspace = useCallback((runId: string, repository: string, replacedId?: string) => {
    if (isDeleted(runId)) return;
    const pinned = new Set(Object.keys(pinnedRunsRef.current));
    setWorkspaceRuns(previous => {
      const updated = bindRunToWorkspace(previous, runId, repository, replacedId, pinned);
      if (updated === previous) return previous;
      writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
      const owner = workspaceKey(repository);
      if (owner && updated[owner]) syncWorkspaceRunOrder(owner, updated[owner]);
      return updated;
    });
  }, [isDeleted, pinnedRunsRef, syncWorkspaceRunOrder]);

  const promoteRun = useCallback((runId: string, repository: string) => {
    setWorkspaceRuns(previous => {
      if (isDeleted(runId)) return previous;
      const pinned = new Set(Object.keys(pinnedRunsRef.current));
      const updated = promoteRunInWorkspace(previous, runId, repository, pinned);
      if (updated === previous) return previous;
      const owner = Object.keys(updated).find(key => updated[key] !== previous[key]);
      if (owner) syncWorkspaceRunOrder(owner, updated[owner]);
      writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
      return updated;
    });
  }, [isDeleted, pinnedRunsRef, syncWorkspaceRunOrder]);

  return { workspaceRuns, setWorkspaceRuns, workspaceRunOrderRef, syncWorkspaceRunOrder, recordRunToWorkspace, promoteRun };
}

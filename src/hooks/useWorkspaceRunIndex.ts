import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { ConversationIndex } from "../features/conversation/conversationIndex";
import { initialRunIds } from "../features/conversation/conversationPersistence";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import { workspaceKey } from "../services/workspaceConversations";
import type { Snapshot } from "../types";
import { useRunCompletionNotifications } from "./useRunCompletionNotifications";
import { useRunIndicators } from "./useRunIndicators";

export function useWorkspaceRunIndex(
  snapshots: RunSnapshotStore, state: Snapshot, repository: string, completionNotifications: boolean,
) {
  const [index] = useState(() => new ConversationIndex(snapshots));
  const metadata = useSyncExternalStore(index.subscribe, index.getSnapshot);
  const { workspaceRuns, archivedRuns, runLabels } = metadata;
  const archivedRunIdSet = useMemo(() => new Set(archivedRuns), [archivedRuns]);
  const [initialIds] = useState(() => initialRunIds(repository, archivedRunIdSet));
  const currentRepoPath = workspaceKey(repository);
  const runs = useMemo(() => workspaceRuns[currentRepoPath] ?? [], [workspaceRuns, currentRepoPath]);

  useEffect(() => snapshots.onCommit(index.syncSnapshotLabel), [snapshots, index]);
  useEffect(() => {
    if (state.runId && state.config?.repository) index.recordRunToWorkspace(state.runId, state.config.repository);
  }, [index, state.runId, state.config?.repository]);

  const { runIndicators } = useRunIndicators(snapshots);
  const openNotificationRunRef = useRef<(runId: string) => void>(() => {});
  const activeWorkingRunIds = useRunCompletionNotifications({
    store: snapshots, runLabels, runIndicators, activeWorkspaceKey: currentRepoPath,
    completionNotifications, openNotificationRunRef,
  });
  // Reordering cards should not restart snapshot polling.
  const allRunIdsKey = useMemo(
    () => [...new Set(Object.values(workspaceRuns).flat().filter(id => !!id && !id.startsWith("pending-")))].sort().join("\u0000"),
    [workspaceRuns],
  );
  const allRunIds = useMemo(() => allRunIdsKey ? allRunIdsKey.split("\u0000") : [], [allRunIdsKey]);
  return {
    index, ...metadata, archivedRunIdSet, currentRepoPath, runs, initialRunIds: initialIds, runIndicators,
    openNotificationRunRef, activeWorkingRunIds, allRunIds,
  };
}

export type WorkspaceRunIndex = ReturnType<typeof useWorkspaceRunIndex>;

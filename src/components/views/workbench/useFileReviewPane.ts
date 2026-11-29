import { useCallback, useEffect, useId, useMemo, useRef } from "react";
import { useWorkspaceChanges } from "../../../hooks/useWorkspaceChanges";
import type { Execution, FileChangeItem, OpenWorkspaceFileRequest, Snapshot } from "../../../types";

interface Options {
  state: Snapshot;
  node?: string;
  attempts: Execution[];
  working: boolean;
  showing: boolean;
  openFile: (request: OpenWorkspaceFileRequest) => void;
}

/** Both layouts must review/open files from the same durable execution scope,
 * independent of which attempts the transcript has paged in. */
export function useFileReviewPane({ state, node, attempts, working, showing, openFile }: Options) {
  const { refresh, loadMore, ...changes } = useWorkspaceChanges({ state, scopedExecutions: node ? attempts : null, isWorking: working });
  const wasShowing = useRef(showing);
  useEffect(() => {
    if (showing && !wasShowing.current) refresh();
    wasShowing.current = showing;
  }, [showing, refresh]);
  const idsKey = useMemo(() => node ? attempts.map(e => e.id).join("\0") : "", [node, attempts]);
  const scopedExecutionIds = useMemo(() => idsKey ? idsKey.split("\0") : undefined, [idsKey]);
  const runId = state.runId;
  const onOpenFile = useCallback((item: FileChangeItem) => openFile({ runId, path: item.path,
    ...(scopedExecutionIds ? { executionIds: scopedExecutionIds } : {}), ...(item.nodes?.length ? { nodes: item.nodes } : {}),
  }), [runId, scopedExecutionIds, openFile]);
  return { ...changes, id: useId(), runId, viewScopeKey: node ? `${runId}:${node}` : runId, scopedExecutionIds, onOpenFile, onLoadMore: loadMore };
}

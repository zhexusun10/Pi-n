import { useEffect, useState } from "react";
import { ConversationIndex } from "../features/conversation/conversationIndex";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import type { Snapshot } from "../types";

// Own one index for the lifetime of this App, without subscribing the shell to
// sidebar changes. Each consumer selects the fields it actually displays.
export function useWorkspaceRunIndex(snapshots: RunSnapshotStore, state: Snapshot) {
  const [index] = useState(() => new ConversationIndex(snapshots));
  useEffect(() => snapshots.onCommit(index.syncSnapshotLabel), [snapshots, index]);
  useEffect(() => {
    if (state.runId && state.config?.repository) index.recordRunToWorkspace(state.runId, state.config.repository);
  }, [index, state.runId, state.config?.repository]);
  return index;
}

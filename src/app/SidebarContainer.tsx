import { memo, useMemo, useState, useSyncExternalStore, type ComponentProps } from "react";
import { Sidebar } from "../components/layout/Sidebar";
import { useAmbientHookRuns } from "../features/ambientHooks/useAmbientHooks";
import type { ConversationIndex } from "../features/conversation/conversationIndex";
import { initialRunIds } from "../features/conversation/conversationPersistence";
import type { WorkspaceStore } from "../features/workspace/workspaceStore";
import { useRunIndicators } from "../hooks/useRunIndicators";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import { workspaceKey } from "../services/workspaceConversations";

type Props = Omit<ComponentProps<typeof Sidebar>,
  "projects" | "runs" | "archivedRunIds" | "hookRuns" | "pinnedRuns" | "runLabels" |
  "runUpdatedAt" | "runCardKeys" | "initialRunIds" | "runIndicators"> & {
  workspace: WorkspaceStore;
  index: ConversationIndex;
  snapshots: RunSnapshotStore;
  ambientHooksReady: boolean;
};

export const SidebarContainer = memo(function SidebarContainer({
  workspace, index, snapshots, ambientHooksReady, ...props
}: Props) {
  const projects = useSyncExternalStore(workspace.subscribe, workspace.getSnapshot);
  const { workspaceRuns, archivedRuns, pinnedRuns, runLabels, runUpdatedAt, runCardKeys } =
    useSyncExternalStore(index.subscribe, index.getSnapshot);
  const { runIndicators } = useRunIndicators(snapshots);
  const hookRuns = useAmbientHookRuns(props.activeRepo, index, ambientHooksReady);
  const archivedRunIds = useMemo(() => new Set(archivedRuns), [archivedRuns]);
  const [initialIds] = useState(() => initialRunIds(props.activeRepo, archivedRunIds));
  const runs = useMemo(() => workspaceRuns[workspaceKey(props.activeRepo)] ?? [], [workspaceRuns, props.activeRepo]);

  return <Sidebar {...props} projects={projects} runs={runs} archivedRunIds={archivedRunIds}
    hookRuns={hookRuns} pinnedRuns={pinnedRuns} runLabels={runLabels} runUpdatedAt={runUpdatedAt}
    runCardKeys={runCardKeys} initialRunIds={initialIds} runIndicators={runIndicators} />;
});

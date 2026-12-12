import { memo, useState, useSyncExternalStore, type ComponentProps } from "react";
import type { FrameSnapshot } from "../../hooks/useFrameBatchedState";
import { useGraphElements } from "../../hooks/useGraphElements";
import type { RunSnapshotStore } from "../../services/runSnapshotStore";
import { tokens } from "../../tokens";
import { GraphWorkbench } from "./GraphWorkbench";
import { useGraphEntrance } from "./workbench/useGraphEntrance";
import { TaskNode } from "../graph/TaskNode";
import { SmoothWorkflowEdge } from "../graph/WorkflowEdge";

// Keep React Flow's node and edge implementations inside the on-demand
// workbench boundary instead of pulling them into the landing page.
const nodeTypes = { work: TaskNode };
const edgeTypes = { workflow: SmoothWorkflowEdge };

type WorkbenchProps = ComponentProps<typeof GraphWorkbench>;
type StreamProps = Omit<WorkbenchProps, "plannerStream"> & {
  stream: FrameSnapshot<WorkbenchProps["plannerStream"]>;
};

// A text frame updates the conversation, not the topology projection above it.
function StreamingWorkbench({ stream, ...props }: StreamProps) {
  const plannerStream = useSyncExternalStore(stream.subscribe, stream.getSnapshot);
  return <GraphWorkbench {...props} plannerStream={plannerStream} />;
}

type Props = Omit<StreamProps, "nodeTypes" | "edgeTypes" | "nodes" | "edges" | "tokens" | "activity"> & {
  snapshots: Pick<RunSnapshotStore, "subscribeView" | "getActivity">;
};

export const AppGraphWorkbench = memo(function AppGraphWorkbench({
  snapshots, ...props
}: Props) {
  const activity = useSyncExternalStore(snapshots.subscribeView, snapshots.getActivity);
  const [freshTurn] = useState(() => {
    const initial = props.stream.getSnapshot();
    return initial.runId === props.state.runId && initial.stage === "planning" && !initial.isContinuation;
  });
  const { recentlyAddedEdgeIds, recentlyAddedNodeNames } = useGraphEntrance(
    props.state.graph, props.isPlanning && !props.recoveredPlanningId && props.routeType === "graph", freshTurn,
  );
  const { nodes, edges } = useGraphElements(
    props.state, props.selected, recentlyAddedEdgeIds, props.selectedMergerId, activity, recentlyAddedNodeNames,
  );
  return <StreamingWorkbench {...props} activity={activity} nodes={nodes} edges={edges}
    nodeTypes={nodeTypes} edgeTypes={edgeTypes} tokens={tokens} />;
});

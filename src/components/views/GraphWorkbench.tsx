import { planningErrorForDisplay } from "../../services/planningRecovery";
import { localizeError, t } from "../../i18n";
import React, { useRef, useState, useEffect, useLayoutEffect, useCallback, useMemo } from "react";
import { createPortal } from "react-dom";
import { useStableCallback } from "../../hooks/useStableCallback";
import {
  ChevronsDownUp, ChevronsUpDown, ChevronLeft, Plus,
} from "lucide-react";
import { useReducedMotion } from "motion/react";
import {
  Snapshot, PlanRouteType, WorkspaceDirectory, Config, ManualNodeRequest,
  PlanningSummary, ChatMessage, ImageAttachment, RuntimeActivity,
  OpenWorkspaceFileRequest, GraphEvent,
} from "../../types";
import { selectedMergerNode } from "../../lib/graphNodeIdentity";
import { createUuid } from "../../lib/uuid";
import type { PromptBoxSubmitOptions } from "../ui/chatgpt-prompt-input";
import type { ConfirmModalState } from "../modals/ConfirmModal";
import { WorkspaceImageProvider } from "../WorkspaceImages";
import { indexOriginalImagePathsFromEvents } from "../../services/originalImagePreview";
import { EditableUserBubble } from "./ChatBubbles";
import { CreateNodeForm } from "./CreateNodeForm";
import { getDesktopTitlebarInset } from "../../services/apiBase";
import type { ConversationExecution } from "../../services/conversationBranch";
import { isNodeWorking, nodeDependenciesCompleted } from "../../lib/nodeWorking";
import { resolveGraphPhase } from "../../lib/graphPhase";
import { ComposerDrafts, type QueuedMessageAction, type QueuedMessageSelection, type RecalledMessage } from "../../services/composerDrafts";
import { nodeSteerReceipts, projectLiveSteerWithdrawals, projectWithdrawnSteers, inlineSteerKey, isPendingSteer, isUncommittedSteer, liveSteerConsumed, nodeInstructionText, numberSteers, steerFallbackPosition, steerRollbackKey, type InlineUserTurnWindow, type LiveSteerMarker } from "../../lib/pendingSteers";
import { useCollapseCards } from "../../services/displayPreferences";
import { shouldDeferOlderExecutions } from "../../services/transcriptPaging";
import {
  CHANGES_SPLIT_RATIO_STORAGE_KEY,
  DEFAULT_CHANGES_SPLIT_RATIO,
  DEFAULT_SPLIT_RATIO,
  SPLIT_RATIO_STORAGE_KEY,
  useWorkbenchResizer,
} from "../../hooks/useWorkbenchResizer";
import { markUserTurnPresented } from "../../services/messageAnimations";
import { useFileReviewPane } from "./workbench/useFileReviewPane";
import { WorkspaceChangesTrigger } from "../changes/WorkspaceChangesPanel";
import { useExecutionOverview } from "../../services/displayPreferences";
import { useSerialConversation } from "./workbench/useSerialConversation";
import { GraphRightPane } from "./workbench/GraphRightPane";
import { useConversationViewport } from "./workbench/useConversationViewport";
import { activityStatusText, publicationActivityStatusText, steerShortcutHint } from "./workbench/workbenchLabels";
import { useSelectedNodeState } from "./workbench/useSelectedNodeState";
import { usePlannerConversationState } from "./workbench/usePlannerConversationState";
import { NodeConversationView } from "./workbench/NodeConversationView";
import { MainConversationView } from "./workbench/MainConversationView";

/** Stable default so an omitted rollback set never invalidates the memos. */
const EMPTY_ID_SET: ReadonlySet<string> = new Set();
/** Stable empty transcript window so a view switch cannot invalidate memos. */
const EMPTY_INLINE_USER_TURNS: Record<string, InlineUserTurnWindow> = {};

/** Planner positions persist within a Conversation; Node views reopen at the
 * newest output, reusing recent bounded byte windows when available. */
interface GraphWorkbenchProps {
  state: Snapshot;
  transcriptRunId?: string;
  composerDrafts?: ComposerDrafts;
  activity?: RuntimeActivity[];
  routeType: PlanRouteType;
  selected: string;
  setSelected: (name: string) => void;
  selectedMergerId: string;
  setSelectedMergerId: (id: string) => void;
  effectiveMessages: Array<ChatMessage>;
  onEditMessage?: (msg: ChatMessage) => void;
  editingMessage?: ChatMessage | null;
  editPrefillText?: string;
  onEditPrefillTextChange?: (text: string) => void;
  onCancelEditMessage?: () => void;
  onInterrupt?: (targetNode?: string, executionId?: string, kind?: "node" | "merger") => void;
  onWithdrawMessages?: (node: string | undefined, requestId: string, queued?: QueuedMessageSelection) => Promise<RecalledMessage[]>;
  isPlanning: boolean;
  plannerStream: any;
  recoveredPlanningId?: string;
  onSendMessage: (val: string, options?: PromptBoxSubmitOptions) => boolean | void | Promise<boolean>;
  onContinuePlanner?: () => boolean | void | Promise<boolean | void>;
  onEditMessageSubmit?: (msg: ChatMessage, newText: string, selectedVersion?: number, editedImages?: ImageAttachment[]) => boolean | void | Promise<boolean | void>;
  onSwitchMessageVersion?: (msg: ChatMessage, targetIndex: number) => void;
  /** Steer cards rolled back after a pause; their text returns to the composer. */
  rolledBackSteerKeys?: ReadonlySet<string>;
  onRollbackSteers?: (keys: string[]) => void;
  /** Planner steer requests whose rejected text returned to the composer; the
   * durable submission must not render a second copy of that draft. */
  revertedPlannerSteerIds?: ReadonlySet<string>;
  onRequestConfirmation: (config: ConfirmModalState) => void;
  followUpQueue?: Array<{ id: string; text: string; node?: string; timestamp: number }>;
  onCancelFollowUp?: (id: string) => void;
  onControl: (action: string, extra?: Record<string, unknown>) => boolean | void | Promise<boolean | void>;
  onAddManualNode: (runId: string, request: ManualNodeRequest) => Promise<boolean>;
  onUpdateUnstartedNodeTask: (runId: string, node: string, oldTask: string, task: string) => Promise<boolean>;
  onOpenEditor: () => void;
  onOpenApproval: () => void;
  onOpenFile: (request: OpenWorkspaceFileRequest) => void;
  repoInfo: WorkspaceDirectory | null;
  config: Config;
  envOverrides?: Record<string, string>;
  active: boolean;
  locked: boolean;
  pendingRequest: boolean;
  publishing: boolean;
  publicationFailed: boolean;
  nodes: any[];
  edges: any[];
  nodeTypes: any;
  edgeTypes: any;
  tokens: any;
  failedPlanning?: PlanningSummary | null;
}

export const GraphWorkbench: React.FC<GraphWorkbenchProps> = React.memo(({
  state: sourceState,
  transcriptRunId = sourceState.runId,
  composerDrafts: suppliedDrafts,
  activity = [],
  routeType,
  selected,
  setSelected,
  selectedMergerId,
  setSelectedMergerId,
  failedPlanning,
  recoveredPlanningId,
  effectiveMessages: sourceMessages,
  onEditMessage,
  editingMessage,
  editPrefillText,
  onEditPrefillTextChange,
  onCancelEditMessage,
  onInterrupt,
  onWithdrawMessages,
  isPlanning,
  plannerStream,
  onSendMessage,
  onContinuePlanner,
  onEditMessageSubmit,
  onSwitchMessageVersion,
  rolledBackSteerKeys = EMPTY_ID_SET,
  onRollbackSteers,
  revertedPlannerSteerIds = EMPTY_ID_SET,
  onRequestConfirmation,
  followUpQueue,
  onCancelFollowUp,
  onControl,
  onAddManualNode,
  onUpdateUnstartedNodeTask,
  onOpenEditor,
  onOpenApproval,
  onOpenFile,
  repoInfo,
  config,
  envOverrides = {},
  active,
  locked,
  pendingRequest,
  publishing,
  publicationFailed,
  nodes,
  edges,
  nodeTypes,
  edgeTypes,
  tokens,
}) => {
  const localDrafts = useMemo(() => new ComposerDrafts(), [sourceState.runId]);
  const composerDrafts = suppliedDrafts ?? localDrafts;
  const { state, messages: effectiveMessages } = useMemo(() => projectWithdrawnSteers(sourceState, sourceMessages), [sourceState, sourceMessages]);
  const [attemptId, setAttemptId] = useState("");
  const showExecutionOverview = useExecutionOverview();
  // A pause/resume request can wait for the runtime lock. Reflect the click
  // immediately instead of leaving the footer silent until the snapshot lands.
  const [controlPending, setControlPending] = useState<"pause" | "resume" | null>(null);
  const [editingTaskNode, setEditingTaskNode] = useState("");
  const [taskDraft, setTaskDraft] = useState("");
  const [creatingNode, setCreatingNode] = useState(false);
  const creationRunRef = useRef("");
  const [pendingNode, setPendingNode] = useState<{ runId: string; id: string } | null>(null);
  const savingNodeId = pendingNode?.runId === state.runId ? pendingNode.id : undefined;
  const [graphMenu, setGraphMenu] = useState<{ x: number; y: number } | null>(null);
  useEffect(() => {
    creationRunRef.current = "";
    setCreatingNode(false);
    setGraphMenu(null);
  }, [state.runId]);
  useEffect(() => {
    const close = () => setGraphMenu(null);
    const escape = (event: KeyboardEvent) => { if (event.key === "Escape") close(); };
    window.addEventListener("click", close);
    // Sidebar menu handlers stop bubbling; close this menu in capture first.
    window.addEventListener("contextmenu", close, true);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("contextmenu", close, true);
      window.removeEventListener("keydown", escape);
    };
  }, []);
  const openGraphMenu = useStableCallback((event: React.MouseEvent | MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
    setGraphMenu({ x: event.clientX, y: event.clientY });
  });
  // Auto-compaction visibility per parsed execution transcript; the working
  // labels swap to "Compacting…" while the node's own session compresses.
  const [compactingAttempts, setCompactingAttempts] = useState<Record<string, boolean>>({});
  // User turns the execution transcript has actually parsed, and whether that
  // window is the complete transcript. The outer steer bubble remains visible
  // until then, so a consumed steer never disappears while Pi is still finishing
  // the current tool call, and a partially loaded window never rolls back a
  // turn it simply has not parsed yet. Windows are scoped to the conversation
  // view: a remounting transcript reports during layout, before a parent effect
  // could clear the previous view, so clearing it here would discard that first
  // report until the transcript happened to change again.
  const inlineTurnsView = `${state.runId}\u0000${selected}`;
  const inlineTurnsViewRef = useRef(inlineTurnsView);
  inlineTurnsViewRef.current = inlineTurnsView;
  const [inlineUserTurnWindows, setInlineUserTurnWindows] = useState<{
    view: string;
    windows: Record<string, InlineUserTurnWindow>;
  }>(() => ({ view: "", windows: {} }));
  const inlineUserTurns = inlineUserTurnWindows.view === inlineTurnsView
    ? inlineUserTurnWindows.windows
    : EMPTY_INLINE_USER_TURNS;
  // View-only send cursors identify newly submitted turns in a partial log;
  // durable events and the transcript remain the source of truth.
  const [liveSteers, setLiveSteers] = useState<LiveSteerMarker[]>([]);
  // Bumped when a paused steer's text is returned to the composer. It remounts
  // the uncontrolled PromptBox so its defaultValue picks up the restored draft.
  const [composerEpoch, setComposerEpoch] = useState(0);
  const handleInlineUserTurns = useCallback((
    execId: string,
    texts: string[],
    complete: boolean,
    turns: { text: string; offset?: number; requestId?: string }[],
    end?: number,
    start?: number,
    steerOffsets?: Readonly<Record<string, number>>,
    steerOffsetsAuthoritative?: boolean,
  ) => {
    const view = inlineTurnsViewRef.current;
    setInlineUserTurnWindows(prev => {
      const windows = prev.view === view ? prev.windows : {};
      const previous = windows[execId];
      const sameOffsets = previous?.steerOffsets === steerOffsets || (
        !!previous?.steerOffsets && !!steerOffsets &&
        Object.keys(previous.steerOffsets).length === Object.keys(steerOffsets).length &&
        Object.entries(steerOffsets).every(([key, value]) => previous.steerOffsets?.[key] === value)
      );
      return previous && previous.complete === complete && previous.start === start && previous.end === end &&
        previous.steerOffsetsAuthoritative === steerOffsetsAuthoritative && sameOffsets &&
        previous.texts.length === texts.length && previous.texts.every((text, index) => text === texts[index]) &&
        previous.turns?.length === turns.length &&
        previous.turns.every((turn, index) => turn.text === turns[index].text && turn.offset === turns[index].offset && turn.requestId === turns[index].requestId)
        ? prev : { view, windows: { ...windows, [execId]: { texts, complete, turns, start, end, steerOffsets, steerOffsetsAuthoritative } } };
    });
  }, []);
  const [plannerHistoryCompacting, setPlannerHistoryCompacting] = useState(false);
  const handleAttemptCompacting = useCallback((execId: string, compacting: boolean) => {
    setCompactingAttempts((prev) => (!!prev[execId] === compacting ? prev : { ...prev, [execId]: compacting }));
  }, []);
  useEffect(() => {
    setAttemptId("");
    setEditingTaskNode("");
    setTaskDraft("");
    onCancelEditMessage?.();
  }, [selected, state.runId]);
  useEffect(() => {
    if (!locked) setControlPending(null);
  }, [locked, state.paused, state.phase]);
  const withdrawalCount = sourceState.events.filter(event => event.type === "steers_withdrawn").length;
  const previousWithdrawals = useRef({ runId: state.runId, removed: new Set<number>() });
  useEffect(() => {
    const previous = previousWithdrawals.current;
    if (previous.runId !== state.runId) setLiveSteers([]);
    else setLiveSteers(markers => projectLiveSteerWithdrawals(markers, sourceState.events, previous.removed));
    previousWithdrawals.current = { runId: state.runId, removed: new Set(sourceState.events
      .filter(event => event.type === "steers_withdrawn").flatMap(event => event.message_sequences ?? [])) };
  }, [state.runId, withdrawalCount]);
  useEffect(() => {
    setSelectedMergerId("");
  }, [state.runId, setSelectedMergerId]);
  // The publication Merger has no planner node; it is addressed through the
  // synthetic card selected in the topology.
  const {
    cardIds,
    publicationMergerSelected,
    isNodeMergerSelected,
    nodeMergerTarget,
    selectedMerger,
    selectedMergerRunning,
    completedMergerReadOnly,
    selectedNode,
    selectedState,
    conversationNode,
    selectedNodeLabel,
    selectedMergerContinuable,
    attempts,
    allExecutions,
    execution,
    executionSession,
    executionUsage,
    executionContext,
    showExecutionTokenUsage,
    isMerger,
    isUnrunNode,
    snapshotModelInfo,
    retryModelInfo,
    nodeTaskText,
    nodeTurns,
    isSelectedNodeWorking,
    isSelectedNodeCompacting,
    waitingForNodeExecution,
  } = useSelectedNodeState({
    state,
    config,
    envOverrides,
    selected,
    selectedMergerId,
    attemptId,
    effectiveMessages,
    rolledBackSteerKeys,
    pendingRequest,
    compactingAttempts,
  });
  const onEditMessageSubmitRef = useRef(onEditMessageSubmit);
  onEditMessageSubmitRef.current = onEditMessageSubmit;
  const currentRunIdRef = useRef(state.runId);
  currentRunIdRef.current = state.runId;
  const handleEditInlineSteer = useCallback((
    executionId: string,
    node: string,
    text: string,
    replacement: string,
    userTurnOffset?: number,
    images?: ImageAttachment[],
    editedImages?: ImageAttachment[],
  ) => {
    const submit = onEditMessageSubmitRef.current;
    if (!submit || userTurnOffset === undefined) return false;
    return submit({
      id: `execution-user-${executionId}-${userTurnOffset}`,
      role: "user",
      text,
      images,
      node,
      runId: currentRunIdRef.current,
      executionId,
      userTurnOffset,
    }, replacement, undefined, editedImages);
  }, []);
  const canEditInlineSteer = Boolean(onEditMessageSubmit) && !locked && !completedMergerReadOnly;
  const { steeredEventsByExecution, stoppedIds } = useMemo(() => {
    const steeredEventsByExecution = new Map<string, GraphEvent[]>();
    const stoppedIds = new Set<string>();
    for (const event of state.events) {
      if (event.type === "execution_stop_requested") {
        for (const id of event.execution_ids ?? []) stoppedIds.add(id);
      } else if (event.type === "steered" && event.execution_id) {
        const list = steeredEventsByExecution.get(event.execution_id);
        if (list) list.push(event);
        else steeredEventsByExecution.set(event.execution_id, [event]);
      }
    }
    return { steeredEventsByExecution, stoppedIds };
  }, [state.events]);
  const executionSteers = (execution: ConversationExecution, messages: ChatMessage[]): ChatMessage[] =>
    execution.historyEndOffset === undefined ? messages.filter(message => message.executionId === execution.id) :
      numberSteers((steeredEventsByExecution.get(execution.id) ?? []).map(event => ({
        id: `event-${event.sequence}`, role: "user", text: event.instruction ?? "", node: execution.node,
        executionId: execution.id, images: event.images, delivery: "steered", steerRequestId: event.request_id,
      })));
  const receiptFor = useMemo(() => nodeSteerReceipts(state.events), [state.events]);
  const fallbackSteersFor = (exec: ConversationExecution, steers: ChatMessage[], markers: LiveSteerMarker[], expanded: boolean) => {
    if (exec.historyEndOffset !== undefined) return [];
    const running = exec.status === "running";
    if (!running && expanded && loadingExecutionIds.has(exec.id) && !inlineUserTurns[exec.id]) return [];
    const stopped = !running && stoppedIds.has(exec.id);
    return steers.map(steer => {
      // Pause only restores unread queue entries. Keep other receipts visible
      // when no inline user turn exists, including after a reload.
      const status = receiptFor(steer)?.status;
      const hideOnStop = stopped && (!status || status === "queued" || status === "consumed");
      return {
        steer, position: steerFallbackPosition(steer, inlineUserTurns, running, expanded,
          markers.find(item => item.key === inlineSteerKey(steer)), hideOnStop),
      };
    });
  };
  const queuedSteerTarget = (steer: ChatMessage) => {
    const receipt = receiptFor(steer);
    if (receipt && receipt.status !== "queued") return;
    const id = steer.steerRequestId;
    const execution = allExecutions.find(exec => exec.id === steer.executionId);
    if (!id || execution?.status !== "running") return;
    const window = inlineUserTurns[execution.id];
    if (window?.turns?.some(turn => turn.requestId === id) || Object.hasOwn(window?.steerOffsets ?? {}, id)) return;
    const live = liveSteers.find(item => item.requestId === id);
    if (window?.steerOffsetsAuthoritative || (live ? !liveSteerConsumed(live, window) : isPendingSteer(steer, inlineUserTurns))) {
      return { id, node: execution.node };
    }
  };
  const renderSteerBubble = (steer: ChatMessage) => {
    if (steer.steerRequestId) markUserTurnPresented(`msg-${steer.steerRequestId}`);
    const queued = queuedSteerTarget(steer);
    const receipt = receiptFor(steer);
    const running = allExecutions.some(exec => exec.id === steer.executionId && exec.status === "running");
    const status = !running && (receipt?.status === "accepted" || receipt?.status === "queued")
      ? "unknown" : receipt?.status;
    const label = status === "failed" ? (receipt?.error ? t("提交失败：{0}", localizeError(receipt.error)) : t("提交失败"))
      : status === "unknown" ? t("送达状态未知；请检查对话后再重试")
      : status === "handled" ? t("已由扩展处理，未必进入对话")
      : status === "accepted" ? t("Agent 已接收，等待处理") : undefined;
    return (
    <div key={steer.id} className="chat-message-row user planner-follow-up queued-steer-message">
      <EditableUserBubble
        text={nodeInstructionText(steer.text)}
        images={steer.images}
        files={steer.files}
        editing={editingMessage?.id === steer.id}
        draft={editPrefillText ?? ""}
        onDraftChange={onEditPrefillTextChange ?? (() => { })}
        onEdit={onEditMessage && !label && !completedMergerReadOnly && (selectedMerger || steer.delivery !== "node_messaged") &&
          // A queued turn is not in Pi's tree yet. Pause returns unread text to
          // the composer; only consumed turns can use historical branching.
          !(running && isUncommittedSteer(steer, inlineUserTurns))
          ? () => { setEditingTaskNode(""); onEditMessage(steer) }
          : undefined}
        onQueueAction={queued && onWithdrawMessages ? action => actOnQueuedMessage(queued.node, queued.id, action) : undefined}
        onCancel={() => onCancelEditMessage?.()}
        onSend={(value, nextImages) => onEditMessageSubmit ? onEditMessageSubmit(steer, value, undefined, nextImages) : onSendMessage(value)}
        disabled={locked}
        versions={steer.versions}
        currentVersionIndex={steer.currentVersionIndex}
        onSwitchVersion={(idx) => onSwitchMessageVersion?.(steer, idx)}
      />
      {label ? <div className="planner-steer-state">{label}</div> :
        status !== "consumed" && (queued || isUncommittedSteer(steer, inlineUserTurns)) && <div className="planner-steer-state">
          {t("已排队，等待当前步骤结束")} · {steerShortcutHint()}
        </div>}
    </div>
  );
  };
  // Apply the continuation layout with the optimistic message, rather than
  // waiting for the backend to insert a new execution and its record header.
  const cardsCollapsed = useCollapseCards();
  useMemo(() => {
    indexOriginalImagePathsFromEvents(state.events);
  }, [state.events]);
  const deferOlderNodeAttempts = useMemo(() => shouldDeferOlderExecutions(attempts, cardsCollapsed), [attempts, cardsCollapsed]);
  const showExecutionRecords = attempts.length > 1 || (waitingForNodeExecution && attempts.length > 0);
  const provisionalRunIdRef = useRef<string | null>(null);
  if (state.runId.startsWith("pending-")) {
    provisionalRunIdRef.current = state.runId;
  }
  const currentRunKey = useMemo(() => {
    // When a newly initiated conversation's provisional pending-* runId resolves
    // to the real server-assigned runId, keep the key stable so the graph pane,
    // canvas, and chat view do not unmount and flicker right after the first send.
    if (provisionalRunIdRef.current && state.runId && !state.runId.startsWith("pending-")) {
      return provisionalRunIdRef.current;
    }
    return state.runId || state.graph.originalGoal || "initial";
  }, [state.runId, state.graph.originalGoal]);
  // A Serial run has one conversation regardless of which graph node is
  // inspected. Keeping `selected` in its key made node selection capture the
  // serial scroll offset and restore it later, leaving the conversation stuck
  // mid-history after switching views or history pages.
  // The pane is also independent of pending vs resolved graph routing: a
  // conversation renders the Planner pane for both `undecided` and `graph`.
  // Folding the raw route into the key would turn route resolution into a view
  // switch, discarding the reader's scroll position and follow state.
  const conversationPaneKey = routeType === "serial" ? "main" : routeType === "graph" && selected ? selected : "planner";
  // A selected publication Merger can precede its first execution. When that
  // execution arrives, the Planner branch is replaced by a Node scroller even
  // though `selected` is unchanged. Give the two actual scrollers distinct
  // identities so their listeners, observers and initial scroll are rebound.
  const conversationScrollerKind = routeType === "graph" && selectedNode ? "node" : "main";
  // The creation form replaces the scroller even when Planner remains selected.
  // Give that absence its own view so returning captures/restores the Planner
  // position and reattaches all listeners and observers to the new scroller.
  const conversationViewKey = creatingNode && routeType === "graph"
    ? JSON.stringify([currentRunKey, "create-node"])
    : JSON.stringify([currentRunKey, "conversation", conversationPaneKey, conversationScrollerKind]);
  const composerDraftKey = JSON.stringify([selected, selectedMerger?.id ?? ""]);
  // Remounting on epoch bumps is the only way to push restored text into the
  // uncontrolled composer without making every keystroke controlled.
  const composerKey = `${composerDraftKey}:${composerEpoch}`;
  const handleComposerChange = (event: React.ChangeEvent<HTMLTextAreaElement>) => {
    const text = event.target.value;
    if (text) composerDrafts?.set(composerDraftKey, text);
    else composerDrafts?.delete(composerDraftKey);
  };
  // Live SSE is ephemeral. After reload or run selection, replay the durable
  // planning JSONL associated with the selected run, never a previous run's stream.
  const {
    showLivePlanner,
    plannerTurnHistory,
    showPlannerDetails,
    savedPlannerIds,
    plannerEdits,
    reviewPlannerIds,
    savedPlannerKey,
    setReadySavedPlannerKey,
    readySavedPlannerViewKey,
    setReadySavedPlannerViewKey,
    setSavedPlannerRecord,
    plannerMessages,
    plannerFollowUps,
    plannerSourceFallbacks,
    livePlannerItems,
    plannerActivityRunning,
    livePlanningId,
    displayedLivePlannerItems,
    skipFirstPersistedTurn,
    effectiveRouteType,
    extendsReadyPlannerHistory,
    useSavedPlanner,
    renderLivePlanner,
    savedPlannerShowsUserTurns,
    pendingPlannerSteers,
    hidePlannerResultCards,
  } = usePlannerConversationState({
    state,
    routeType,
    isPlanning,
    plannerStream,
    recoveredPlanningId,
    failedPlanning,
    transcriptRunId,
    provisionalRunIdRef,
    effectiveMessages,
    revertedPlannerSteerIds,
  });
  const [graphPane, setGraphPane] = useState({ collapsed: false, generation: 0 });
  // Scoped to the active conversation key so switching conversations resets
  // immediately without a stale render frame.
  const [changesPaneRunKey, setChangesPaneRunKey] = useState<string | null>(null);
  const [rightPaneClosingRunKey, setRightPaneClosingRunKey] = useState<string | null>(null);
  const [changesOverlaySettled, setChangesOverlaySettled] = useState(false);
  const hasGraphPaneRef = useRef(false);
  const currentRunKeyRef = useRef(currentRunKey);
  currentRunKeyRef.current = currentRunKey;
  // Narrow workspaces show one pane at a time without unmounting either view.
  const [narrowGraphVisible, setNarrowGraphVisible] = useState(false);
  const conversationSwitchRef = useRef<HTMLButtonElement>(null);
  const graphPaneCollapsed = graphPane.collapsed;
  const graphPaneNeedsFocus = useRef(false);
  const graphPaneRef = useRef<HTMLDivElement>(null);
  const graphResizerRef = useRef<HTMLDivElement | null>(null);
  const collapseGraphPane = useStableCallback((): void => {
    captureInstantPaneAnchor();
    // Keep the exiting canvas at its actual width, including after a drag to
    // the minimum; the shrinking aperture clips it rather than refitting it.
    const pane = graphPaneRef.current;
    if (pane) pane.style.setProperty("--graph-exit-width", `${pane.getBoundingClientRect().width}px`);
    if (!hasGraphPaneRef.current) {
      setRightPaneClosingRunKey(currentRunKeyRef.current);
      setChangesOverlaySettled(false);
      setChangesPaneRunKey(null);
      setNarrowGraphVisible(false);
      return;
    }
    graphPaneNeedsFocus.current = true;
    setGraphPane(current => ({ ...current, collapsed: true }));
  });
  const expandGraphPane = useStableCallback((): void => {
    captureInstantPaneAnchor();
    graphPaneNeedsFocus.current = true;
    setGraphPane(current => ({ ...current, collapsed: false }));
  });
  const focusGraphPaneToggle = useCallback((control: HTMLElement | null) => {
    if (control && graphPaneNeedsFocus.current) {
      control.focus({ preventScroll: true });
      graphPaneNeedsFocus.current = false;
    }
  }, []);
  const setGraphResizerRef = useCallback((control: HTMLDivElement | null) => {
    graphResizerRef.current = control;
    focusGraphPaneToggle(control);
  }, [focusGraphPaneToggle]);
  // Only an accepted graph mutation may open the pane: a failed or still-running
  // `edit_graph` call leaves the draft unchanged, so it must not reveal an empty
  // topology on the right.
  const hasAcceptedGraphTool = (t: any) =>
    t?.toolName === "edit_graph" && t.status === "success" && !t.isError;
  const hasGraphToolCalled =
    (plannerStream.items || []).some(hasAcceptedGraphTool) ||
    (plannerStream.tools || []).some(hasAcceptedGraphTool);
  const hasGraphPane = routeType === "graph" && (state.graph.nodes.length > 0 || hasGraphToolCalled);
  hasGraphPaneRef.current = hasGraphPane;
  const changesPaneOpen = changesPaneRunKey === currentRunKey;
  const { workbenchRef, isResizing, splitRatio, handleStartResize, handleResizeKeyDown, handleResetResizer } =
    useWorkbenchResizer({
      onCollapse: collapseGraphPane,
      collapsed: hasGraphPane ? graphPaneCollapsed : !changesPaneOpen,
      storageKey: hasGraphPane ? SPLIT_RATIO_STORAGE_KEY : CHANGES_SPLIT_RATIO_STORAGE_KEY,
      defaultRatio: hasGraphPane ? DEFAULT_SPLIT_RATIO : DEFAULT_CHANGES_SPLIT_RATIO,
    });
  const {
    serialNode, serialNodeState, serialExecutions, serialExecution, serialTurns, deferOlderSerialExecutions,
    serialSession, serialUsage, serialContext, showSerialTokenUsage, serialModelInfo, serialRetryModelInfo,
  } = useSerialConversation({ routeType, state, cardsCollapsed, allExecutions, config, envOverrides, effectiveMessages, rolledBackSteerKeys });

  const isSerialExecution = routeType === "serial" && state.graph.nodes.length > 0;
  // Pausing a node must not strand a steer Pi never read: the card disappears
  // (the stopped execution stops rendering it) and its text returns to the
  // composer so the user can edit and resend it instead of hitting an edit that
  // cannot find the turn in the Pi conversation tree.
  const restoreUncommittedSteerDrafts = useCallback((targetNode?: string) => {
    const steers = routeType === "serial"
      ? serialTurns.flatMap(turn => turn.steerMessages ?? [])
      : nodeTurns.flatMap(turn => turn.steerMessages ?? []);
    // Only the live attempts being interrupted can still read a queued steer.
    // A collapsed historical attempt would look uncommitted simply because its
    // transcript is not mounted, and a node stop must not touch other nodes.
    const running = new Set([...state.executions, ...(state.mergers ?? [])]
      .filter(execution => execution.status === "running" && (!targetNode || execution.node === targetNode))
      .map(execution => execution.id));
    const unread = steers.filter(message => {
      const receipt = receiptFor(message);
      return (!receipt || receipt.status === "queued") && message.executionId !== undefined &&
        running.has(message.executionId) && isUncommittedSteer(message, inlineUserTurns);
    });
    if (unread.length === 0) return;
    const keys = unread.map(steerRollbackKey).filter((key): key is string => !!key);
    if (keys.length > 0) onRollbackSteers?.(keys);
    // Editing the rolled-back steer disabled the composer; its card is about to
    // disappear, so leave the edit instead of stranding a disabled input.
    const editingKey = editingMessage ? steerRollbackKey(editingMessage) : null;
    if (editingKey && keys.includes(editingKey)) onCancelEditMessage?.();
    const texts = unread.map(message => nodeInstructionText(message.text)).filter(Boolean);
    if (texts.length === 0) return;
    const existing = (composerDrafts?.get(composerDraftKey) ?? "").trim();
    const restored = texts.join("\n\n");
    composerDrafts?.set(composerDraftKey, existing ? `${existing}\n\n${restored}` : restored);
    setComposerEpoch(epoch => epoch + 1);
  }, [routeType, serialTurns, nodeTurns, inlineUserTurns, receiptFor, state.executions, state.mergers, composerDrafts, composerDraftKey, onRollbackSteers, editingMessage, onCancelEditMessage]);
  const serialWorkingAfterMessage = serialTurns.length > 0 && serialTurns[serialTurns.length - 1].executions.length === 0 &&
    !serialTurns[serialTurns.length - 1].userMessage.executionId;
  const serialDependenciesCompleted = !serialNode ||
    nodeDependenciesCompleted(state.graph, state.nodes, serialNode.id);
  const isSerialWorking = isNodeWorking(serialNodeState?.status, serialExecution, pendingRequest,
    serialWorkingAfterMessage ? serialTurns[serialTurns.length - 1].userMessage : undefined,
    state.paused, serialDependenciesCompleted, (serialNodeState?.pendingMessages?.length ?? 0) > 0);
  // Serial auto-approval runs after planning releases its busy state, and
  // approval returns before the background driver starts the waiting node.
  // Both phases belong to first-execution startup, not an idle conversation.
  const isSerialAwaitingStart = !serialExecution && !state.paused && (
    state.phase === "awaiting_approval" ||
    (state.approved && state.phase === "running" && serialNodeState?.status === "waiting")
  );
  const isMainViewWorking = routeType === "serial" ? (isPlanning || isSerialAwaitingStart || isSerialWorking) : isPlanning;
  // A disabled composer keeps an empty placeholder; an idle one invites typing.
  const nodeComposerDisabled = locked || !!editingMessage || !state.approved || completedMergerReadOnly ||
    (!!selectedMerger && !selectedMergerRunning && !selectedMergerContinuable);
  const mainComposerDisabled = !!editingMessage || (locked && !isPlanning);
  const withdrawMessages = onWithdrawMessages ? (requestId: string) =>
    onWithdrawMessages(selectedNode ? conversationNode : serialNode?.id, requestId) : undefined;
  async function actOnQueuedMessage(node: string | undefined, id: string, action: QueuedMessageAction) {
    if (!onWithdrawMessages) return;
    const selection = { id, action };
    await composerDrafts.queueAction(composerDraftKey,
      requestId => onWithdrawMessages(node, requestId, selection), selection);
  }
  // Use the same eligibility and IDs as the per-message ↑ buttons. A stale
  // transcript may lose the race with Pi; never retry by matching draft text.
  function firstQueuedTarget() {
    if (routeType === "graph" && !selectedNode) {
      const row = pendingPlannerSteers.find(row => row.status === "queued");
      return row && { id: row.id, node: undefined };
    }
    for (const turn of routeType === "serial" ? serialTurns : nodeTurns) {
      if (!turn.executions.some(exec => exec.status === "running")) continue;
      for (const steer of turn.steerMessages ?? []) {
        const target = queuedSteerTarget(steer);
        if (target) return target;
      }
    }
  }
  const firstQueued = onWithdrawMessages && firstQueuedTarget();
  const sendQueuedMessage = firstQueued ? () => actOnQueuedMessage(firstQueued.node, firstQueued.id, "send") : undefined;
  // Live SSE and the durable-JSONL poller can both observe the Planner's
  // compaction; either source is enough to relabel the working indicator.
  const isMainViewCompacting = isMainViewWorking &&
    ((showLivePlanner && !!plannerStream?.compacting) || plannerHistoryCompacting);
  const completed = Object.values(state.nodes).filter((n) => n.status === "completed").length;
  const hasPausedNodes = Object.values(state.nodes).some((node) => node.status === "paused");
  const resumingPausedWork = hasPausedNodes || (state.paused && Object.values(state.nodes)
    .some((node) => node.status === "waiting" || node.status === "dirty"));
  const hasOtherFailures = Object.values(state.nodes).some((node) => node.status === "failed" || node.status === "blocked");
  // A poll can return the old draft while the Planner is revising it. The
  // backend also exposes when failed nodes can be explicitly continued.
  const canContinue = !publishing && !publicationFailed &&
    (state.paused || state.canResume === true);
  // The backend determines whether this specific node can be retried safely,
  // independently of the run-wide footer's recovery ordering.
  const canContinueNode = (node?: { canResume?: boolean }) =>
    node?.canResume === true && !isPlanning && !publishing && !publicationFailed && controlPending === null;
  const continueNode = (node: string) => {
    setControlPending("resume");
    return onControl("resume_node", { node });
  };
  const graphPhase = resolveGraphPhase({
    isPlanning,
    approved: state.approved,
    paused: state.paused,
    canResume: state.canResume,
    publishing,
    publicationFailed,
    phase: state.phase,
    active,
    nodes: state.nodes,
    executions: state.executions,
    mergers: state.mergers,
  });
  const publicationStatus = state.publication?.status;
  const publicationMerging = graphPhase === "merging" || publicationStatus === "merging";
  const publicationWriting = graphPhase === "publishing" || publicationStatus === "publishing";
  const publicationWorking = publicationMerging || publicationWriting;
  // Live publication steps explain I/O, not an active Merger's conflict repair.
  const publicationStep = publicationWriting && !publicationMerging ? publicationActivityStatusText(activity) : undefined;
  const activityStatus = publicationStep ?? activityStatusText(activity);
  const publicationWorkingLabel = publicationMerging ? "Merging…"
    : publicationWriting ? publicationStep ?? "Publishing…"
      : selectedMerger?.node === "merger" && selectedMerger.status === "running" ? "Publishing…"
        : undefined;
  const publicationFailedNow = graphPhase === "publication_failed" || publicationStatus === "failed";
  const canRetryPublication = state.phase === "publication_failed" && !isPlanning && controlPending === null &&
    ![...state.executions, ...(state.mergers ?? [])].some(item => item.status === "running");
  const retryPublication = () => {
    setControlPending("resume");
    return onControl("retry_publication");
  };
  const continueSelectedAgent = selectedMerger
    ? publicationMergerSelected && canRetryPublication
      ? retryPublication
      : isNodeMergerSelected && selectedMerger.status === "failed" && canContinueNode(state.nodes[nodeMergerTarget])
        ? () => continueNode(nodeMergerTarget)
        : undefined
    : selectedNode && canContinueNode(selectedState) ? () => continueNode(selectedNode.id) : undefined;
  const publicationErrorText = publicationFailedNow ? state.publication?.error ?? "" : "";
  const publicationTarget = publicationWorking || publicationFailedNow ? state.publication?.repository : undefined;
  const hasCompletedPublication = routeType === "graph" && (
    state.publication?.status === "completed" ||
    (state.phase === "completed" && state.publication?.status !== "failed" && state.publication?.status !== "publishing" && state.publication?.status !== "merging")
  );
  // The topology footer narrates the run, so each distinct label fades in
  // instead of swapping in place. Keys exclude live numbers (token totals
  // update on every poll) and only track copy that actually changes.
  const footerStatusKey = activityStatus ? `activity:${activityStatus}`
    : publicationFailedNow ? "publication:failed"
      : publicationWorking ? `publication:${publicationMerging ? "merging" : "publishing"}`
        : `phase:${graphPhase}:${state.approved ? "approved" : "draft"}:${resumingPausedWork ? "resuming" : "stopped"}:${hasOtherFailures ? "failed" : "clean"}`;
  // The same phase decides which control group is on screen; keeping its key
  // separate lets replacement buttons animate in without re-entering when only
  // their label or disabled state changes (Pause -> Pausing -> Continue).
  const footerControlKey = publicationFailedNow ? "publication:failed"
    : graphPhase === "awaiting_approval" ? "approval"
      : state.approved && !publicationWorking ? "execution"
        : "none";
  const reduceMotion = useReducedMotion();
  // Each conversation owns a fresh ReactFlow store and measured viewport.
  const hasRightPane = hasGraphPane || changesPaneOpen;
  const showRightPane = hasRightPane && !graphPaneCollapsed;
  const rightPaneClosing = rightPaneClosingRunKey === currentRunKey && !showRightPane;
  const showingChangesPane = showRightPane && changesPaneOpen;
  // On a quick reversal AnimatePresence reuses the exiting separator, so its
  // ref does not mount again to transfer focus back from the expand button.
  useLayoutEffect(() => {
    if (showRightPane) focusGraphPaneToggle(graphResizerRef.current);
  }, [showRightPane, focusGraphPaneToggle]);

  const planningFailure = !isPlanning && failedPlanning
    ? planningErrorForDisplay(failedPlanning.error || (failedPlanning.status === "failed" ? t("规划阶段异常中断") : ""))
    : "";
  const {
    loadingExecutionIds, followSubmittedMessage, chatScrollRef, conversationPaneRef, captureInstantPaneAnchor, handleChatScroll,
    wasLivePlanning, conversationRevealStyle, isConversationReady, initialFillPending, isUserScrolledUpRef,
    foregroundExecutionId, foregroundExecutionReady, collapsedAttemptIds, openedAttemptIds,
    isAttemptExpanded, handleToggleAttempt, handleExpandableContentChange, handleExecutionOutputReady,
    handleExecutionLoadingChange, effectiveCardsCollapsed, cardsTransition, toggleCardsCollapsed,
    handleWorkspaceDetailsBeforeToggle, handleWorkspaceDetailsAfterToggle, scrollBottomBtnRef,
    scrollToBottom, plannerRowHeightsRef, conversationScrollStateRef, updatePlannerRestoredScroll,
    setPlannerHistoryLoading, savedPlannerViewKey, failureNoticeRef,
  } = useConversationViewport({
    state, conversationViewKey, currentRunKey, selected, hasSelectedNode: Boolean(selectedNode), isUnrunNode, isPlanning,
    failureNoticeKey: planningFailure ? `${failedPlanning?.planningId}:${planningFailure}` : "",
    hidePlannerResultCards, plannerStream, effectiveMessages, execution,
    foregroundExecution: routeType === "serial" ? serialExecutions.at(-1) : attempts.at(-1),
    routeType, showExecutionRecords, showExecutionOverview, savedPlannerCount: savedPlannerIds.length,
    savedPlannerKey, useSavedPlanner, readySavedPlannerViewKey, extendsReadyPlannerHistory, cardsCollapsed,
    layout: { showRightPane, isResizing, reduceMotion },
  });

  const handleSendMessageWithScroll = useCallback(async (val: string, options?: PromptBoxSubmitOptions) => {
    options = { ...options, requestId: options?.requestId ?? createUuid() };
    const submittedDraft = composerDrafts.get(composerDraftKey);
    const submittedImages = composerDrafts.recall(composerDraftKey).images;
    followSubmittedMessage();
    const targetNode = routeType === "serial" ? state.graph.nodes[0]?.id : selectedNode?.id;
    const targetExecution = selectedMerger
      ? (selectedMerger.status === "running" ? selectedMerger : undefined)
      : [...state.executions].reverse().find(item => item.node === targetNode && item.status === "running");
    const text = nodeInstructionText(val);
    let marker: LiveSteerMarker | undefined;
    if (targetExecution && text) {
      const acceptedCount = state.events.filter(event => event.type === "steered" && event.execution_id === targetExecution.id &&
        nodeInstructionText(event.instruction ?? "") === text).length;
      const ordinal = Math.max(acceptedCount, ...effectiveMessages.filter(message => message.delivery === "steered" &&
        message.executionId === targetExecution.id && nodeInstructionText(message.text) === text)
        .map(message => (message.inlineSteerOrdinal ?? -1) + 1));
      const key = inlineSteerKey({ id: "", role: "user", text, delivery: "steered", executionId: targetExecution.id, inlineSteerOrdinal: ordinal, steerRequestId: options.requestId })!;
      const window = inlineUserTurns[targetExecution.id];
      const afterOffset = window?.end ?? targetExecution.outputBytes ?? 0;
      const occurrence = 1 + liveSteers.filter(item => item.executionId === targetExecution.id && item.text === text &&
        item.afterOffset <= afterOffset && !liveSteerConsumed(item, window)).length;
      marker = { key, requestId: options.requestId, executionId: targetExecution.id, text, afterOffset, occurrence, images: options?.images,
        files: options?.files?.map(file => ({ name: file.name, size: file.size, type: file.type })) };
      setLiveSteers(previous => [...previous.filter(item => item.key !== key), marker!]);
    }
    let accepted: boolean | void;
    try {
      accepted = await onSendMessage(val, options);
    } catch (error) {
      if (marker) setLiveSteers(previous => previous.filter(item => item.key !== marker!.key));
      throw error;
    }
    if (accepted === false && marker) setLiveSteers(previous => previous.filter(item => item.key !== marker!.key));
    // Acceptance may arrive after this view unmounts. Clear only its own draft,
    // and never a newer draft entered after navigating back to this conversation.
    if (accepted !== false) composerDrafts.clearSubmitted(composerDraftKey, submittedDraft, submittedImages);
    return accepted !== false;
  }, [onSendMessage, followSubmittedMessage, composerDrafts, composerDraftKey,
    routeType, state.graph.nodes, state.executions, state.events, selectedNode?.id, selectedMerger, effectiveMessages, inlineUserTurns, liveSteers]);

  const graphCanvasRef = useRef<HTMLDivElement>(null);
  const graphViewportKey = `${currentRunKey}:${graphPane.generation}`;

  const isCurrentViewWorking =
    selectedNode && routeType === "graph"
      ? isSelectedNodeWorking
      : isMainViewWorking ||
      graphPhase === "running" ||
      graphPhase === "publishing" ||
      graphPhase === "merging" ||
      // Standalone publication-Merger turns keep the Run completed; source
      // follow-ups can likewise run outside the ordinary running phase.
      state.executions.some(execution => execution.status === "running") ||
      (state.mergers ?? []).some(execution => execution.status === "running");

  const fileReview = useFileReviewPane({ state, node: routeType === "graph" ? selectedNode?.id : undefined,
    attempts, working: isCurrentViewWorking, showing: showingChangesPane, openFile: onOpenFile });

  const selectGraphNode = useStableCallback((id: string) => {
    if (!id) { setSelected(""); setSelectedMergerId(""); return; }
    creationRunRef.current = "";
    setCreatingNode(false);
    if (narrowGraphVisible) {
      setNarrowGraphVisible(false);
      // Only the narrow layout exposes this button; desktop focus is unchanged.
      if (conversationSwitchRef.current?.getClientRects().length) conversationSwitchRef.current.focus();
    }
    const mergerNode = selectedMergerNode(state.graph, state.mergers, id, "", cardIds);
    if (mergerNode === "merger") {
      const publicationMergers = (state.mergers ?? []).filter(item => item.node === "merger");
      const runningMerger = publicationMergers.find(item => item.status === "running");
      const merger = runningMerger ?? publicationMergers.at(-1);
      setSelected(id);
      setSelectedMergerId(merger?.id ?? "");
      setAttemptId(merger?.id ?? "");
      return;
    }
    if (mergerNode?.startsWith("merge:")) {
      const target = mergerNode.slice(6);
      const targetMergers = (state.mergers ?? []).filter(item => item.node === `merge:${target}`);
      const runningMerger = targetMergers.find(item => item.status === "running");
      const merger = runningMerger ?? targetMergers.at(-1);
      setSelected(id);
      setSelectedMergerId(merger?.id ?? "");
      setAttemptId(merger?.id ?? "");
    } else {
      setSelected(id);
      setSelectedMergerId("");
      setAttemptId("");
    }
  });

  const [openDetailsView, setOpenDetailsView] = useState<string | null>(null);
  const detailsPanelOpen = openDetailsView === conversationViewKey;
  const toggleDetailsPanel = useCallback(() => {
    setOpenDetailsView(current => current === conversationViewKey ? null : conversationViewKey);
  }, [conversationViewKey]);
  useEffect(() => {
    setOpenDetailsView(null);
  }, [conversationViewKey]);

  const closeChangesPane = useCallback(() => {
    setChangesOverlaySettled(false);
    if (!hasGraphPaneRef.current) {
      captureInstantPaneAnchor();
      const pane = graphPaneRef.current;
      if (pane) pane.style.setProperty("--graph-exit-width", `${pane.getBoundingClientRect().width}px`);
      if (!reduceMotion) setRightPaneClosingRunKey(currentRunKeyRef.current);
      setNarrowGraphVisible(false);
    }
    setChangesPaneRunKey(null);
  }, [captureInstantPaneAnchor, reduceMotion]);

  const handleChangesOverlayEntered = useCallback(() => {
    setChangesOverlaySettled(true);
  }, []);

  const toggleChangesPane = useCallback(() => {
    if (changesPaneOpen && !graphPaneCollapsed) {
      closeChangesPane();
      return;
    }
    if (!showRightPane) captureInstantPaneAnchor();
    setRightPaneClosingRunKey(null);
    setChangesOverlaySettled(Boolean(reduceMotion));
    setChangesPaneRunKey(currentRunKey);
    if (graphPaneCollapsed) {
      setGraphPane(current => ({ ...current, collapsed: false }));
    }
    const stageWidth = workbenchRef.current?.clientWidth ?? window.innerWidth;
    if (stageWidth <= 720) {
      setNarrowGraphVisible(true);
    }
  }, [changesPaneOpen, graphPaneCollapsed, closeChangesPane, currentRunKey, reduceMotion, workbenchRef, showRightPane, captureInstantPaneAnchor]);

  const changesTrigger = <WorkspaceChangesTrigger
    summary={fileReview.summary}
    isLoaded={fileReview.isLoaded}
    panelId={fileReview.id}
    isOpen={fileReview.isLoaded && showingChangesPane}
    onToggle={toggleChangesPane}
  />;
  const collapseCardsTrigger = (
    <button
      type="button"
      className="workspace-details-trigger workspace-cards-toggle-trigger"
      data-testid="collapse-cards-trigger"
      aria-pressed={cardsCollapsed}
      onMouseDown={(event) => {
        // Keep a pointer click from moving the conversation to reveal the
        // focused footer control while the card transition changes its height.
        event.preventDefault();
      }}
      onClick={toggleCardsCollapsed}
    >
      <span>{cardsCollapsed ? t("展开卡片") : t("收起卡片")}</span>
      {cardsCollapsed
        ? <ChevronsUpDown size={12} className="workspace-details-chevron" aria-hidden="true" />
        : <ChevronsDownUp size={12} className="workspace-details-chevron" aria-hidden="true" />}
    </button>
  );
  const footerSummaryActions = <>
    {changesTrigger}
    {collapseCardsTrigger}
  </>;

  return (
    <WorkspaceImageProvider runId={state.runId}>
    <section
      // Keep exit animations and split-width transitions within one Conversation.
      key={currentRunKey}
      className={`workbench ${isResizing ? "resizing" : ""} ${showRightPane ? "graph-mode" : "dialogue-only-mode"} ${hasGraphPane && graphPaneCollapsed ? "graph-collapsed" : ""} ${rightPaneClosing ? "right-pane-closing" : ""} ${narrowGraphVisible && showRightPane ? "narrow-graph-visible" : ""} ${isPlanning ? "planning-active" : "historical-settled"} ${wasLivePlanning ? "was-live-planning" : ""}`}
      ref={workbenchRef}
      style={{
        "--workbench-split-ratio": splitRatio,
        "--workbench-left-width": `${splitRatio * 100}%`,
      } as React.CSSProperties}
    >
      {hasRightPane && (
        <div className="workbench-view-switcher" role="group" aria-label={t("工作台视图")}>
          <button type="button" ref={conversationSwitchRef} aria-pressed={!narrowGraphVisible || graphPaneCollapsed}
            onClick={() => setNarrowGraphVisible(false)}>{t("对话视图")}</button>
          {hasGraphPane && (
            <button type="button" aria-pressed={narrowGraphVisible && !graphPaneCollapsed && !changesPaneOpen}
              onClick={() => { setChangesPaneRunKey(null); setNarrowGraphVisible(true); if (graphPaneCollapsed) expandGraphPane(); }}>
              {t("执行拓扑图")}
            </button>
          )}
          {changesPaneOpen && (
            <button type="button" aria-pressed={narrowGraphVisible && !graphPaneCollapsed && changesPaneOpen}
              onClick={() => { setNarrowGraphVisible(true); if (graphPaneCollapsed) expandGraphPane(); }}>
              {t("文件变更")}
            </button>
          )}
        </div>
      )}
      {/* Keep the grey surface outside all content reveal animations. */}
      <div
        ref={conversationPaneRef}
        className={`conversation-pane ${showRightPane ? "split" : "full-width"}`}
        style={showRightPane ? undefined : { width: "100%", maxWidth: "100%" }}
      >
        {creatingNode && routeType === "graph" ? (
          <CreateNodeForm key={state.runId} state={state} saving={Boolean(savingNodeId)} feedbackEnabled={state.config ? (state.config.feedbackEnabled ?? false) : (config.feedbackEnabled ?? false)} busy={locked || isPlanning || publishing || publicationFailed || state.phase === "launching_result"}
            onCancel={() => { creationRunRef.current = ""; setCreatingNode(false); }}
            onRequestConfirmation={onRequestConfirmation}
            onSave={async (request) => {
              const runId = state.runId;
              const preview = { runId, id: request.node.id };
              setPendingNode(preview);
              try {
                const accepted = await onAddManualNode(runId, request);
                if (accepted && creationRunRef.current === runId) {
                  creationRunRef.current = "";
                  setCreatingNode(false);
                  setSelectedMergerId("");
                  setSelected(request.node.id);
                }
                return accepted;
              } finally {
                setPendingNode(current => current === preview ? null : current);
              }
            }} />
        ) : selectedNode && routeType === "graph" ? (
          <NodeConversationView
            state={state}
            config={config}
            routeType={routeType}
            currentRunKey={currentRunKey}
            conversationViewKey={conversationViewKey}
            selectedNode={selectedNode}
            selectedState={selectedState}
            selectedNodeLabel={selectedNodeLabel}
            nodeTaskText={nodeTaskText}
            conversationNode={conversationNode}
            isNodeMergerSelected={isNodeMergerSelected}
            publicationMergerSelected={publicationMergerSelected}
            isMerger={isMerger}
            selectedMerger={selectedMerger}
            selectedMergerRunning={Boolean(selectedMergerRunning)}
            completedMergerReadOnly={Boolean(completedMergerReadOnly)}
            isUnrunNode={isUnrunNode}
            attempts={attempts}
            execution={execution}
            executionSession={executionSession}
            executionUsage={executionUsage}
            executionContext={executionContext}
            snapshotModelInfo={snapshotModelInfo}
            showExecutionTokenUsage={showExecutionTokenUsage}
            retryModelInfo={retryModelInfo}
            nodeTurns={nodeTurns}
            showExecutionRecords={showExecutionRecords}
            waitingForNodeExecution={waitingForNodeExecution}
            deferOlderNodeAttempts={deferOlderNodeAttempts}
            foregroundExecutionId={foregroundExecutionId}
            foregroundExecutionReady={foregroundExecutionReady}
            collapsedAttemptIds={collapsedAttemptIds}
            openedAttemptIds={openedAttemptIds}
            isAttemptExpanded={isAttemptExpanded}
            handleToggleAttempt={handleToggleAttempt}
            isSelectedNodeWorking={isSelectedNodeWorking}
            isSelectedNodeCompacting={isSelectedNodeCompacting}
            activity={activity}
            publicationWorkingLabel={publicationWorkingLabel}
            footerSummaryActions={footerSummaryActions}
            detailsPanelOpen={detailsPanelOpen}
            toggleDetailsPanel={toggleDetailsPanel}
            handleWorkspaceDetailsBeforeToggle={handleWorkspaceDetailsBeforeToggle}
            handleWorkspaceDetailsAfterToggle={handleWorkspaceDetailsAfterToggle}
            isConversationReady={isConversationReady}
            initialFillPending={initialFillPending}
            isUserScrolledUpRef={isUserScrolledUpRef}
            chatScrollRef={chatScrollRef}
            scrollBottomBtnRef={scrollBottomBtnRef}
            handleChatScroll={handleChatScroll}
            scrollToBottom={scrollToBottom}
            conversationRevealStyle={conversationRevealStyle}
            editingTaskNode={editingTaskNode}
            setEditingTaskNode={setEditingTaskNode}
            taskDraft={taskDraft}
            setTaskDraft={setTaskDraft}
            editingMessage={editingMessage}
            editPrefillText={editPrefillText}
            onEditPrefillTextChange={onEditPrefillTextChange}
            onEditMessage={onEditMessage}
            onCancelEditMessage={onCancelEditMessage}
            onEditMessageSubmit={onEditMessageSubmit}
            onSwitchMessageVersion={onSwitchMessageVersion}
            onSendMessage={onSendMessage}
            onUpdateUnstartedNodeTask={onUpdateUnstartedNodeTask}
            onRequestConfirmation={onRequestConfirmation}
            setSelected={setSelected}
            setSelectedMergerId={setSelectedMergerId}
            locked={locked}
            executionSteers={executionSteers}
            liveSteers={liveSteers}
            fallbackSteersFor={fallbackSteersFor}
            renderSteerBubble={renderSteerBubble}
            handleExpandableContentChange={handleExpandableContentChange}
            handleExecutionOutputReady={handleExecutionOutputReady}
            handleExecutionLoadingChange={handleExecutionLoadingChange}
            handleAttemptCompacting={handleAttemptCompacting}
            effectiveCardsCollapsed={effectiveCardsCollapsed}
            cardsTransition={cardsTransition}
            canEditInlineSteer={canEditInlineSteer}
            handleEditInlineSteer={handleEditInlineSteer}
            handleInlineUserTurns={handleInlineUserTurns}
            followUpQueue={followUpQueue}
            onCancelFollowUp={onCancelFollowUp}
            composerKey={composerKey}
            composerDrafts={composerDrafts}
            composerDraftKey={composerDraftKey}
            handleComposerChange={handleComposerChange}
            handleSendMessageWithScroll={handleSendMessageWithScroll}
            onInterrupt={onInterrupt}
            restoreUncommittedSteerDrafts={restoreUncommittedSteerDrafts}
            withdrawMessages={withdrawMessages}
            sendQueuedMessage={sendQueuedMessage}
            continueSelectedAgent={continueSelectedAgent}
            nodeComposerDisabled={nodeComposerDisabled}
          />
        ) : (
          <MainConversationView
            state={state}
            config={config}
            repoInfo={repoInfo}
            envOverrides={envOverrides}
            routeType={routeType}
            effectiveRouteType={effectiveRouteType}
            currentRunKey={currentRunKey}
            conversationViewKey={conversationViewKey}
            transcriptRunId={transcriptRunId}
            isPlanning={isPlanning}
            plannerStream={plannerStream}
            failedPlanning={failedPlanning}
            isUnrunNode={isUnrunNode}
            isConversationReady={isConversationReady}
            initialFillPending={initialFillPending}
            isUserScrolledUpRef={isUserScrolledUpRef}
            chatScrollRef={chatScrollRef}
            scrollBottomBtnRef={scrollBottomBtnRef}
            failureNoticeRef={failureNoticeRef}
            handleChatScroll={handleChatScroll}
            scrollToBottom={scrollToBottom}
            conversationRevealStyle={conversationRevealStyle}
            serialTurns={serialTurns}
            serialExecutions={serialExecutions}
            serialNode={serialNode}
            serialNodeState={serialNodeState}
            serialExecution={serialExecution}
            serialSession={serialSession}
            serialUsage={serialUsage}
            serialContext={serialContext}
            serialModelInfo={serialModelInfo}
            showSerialTokenUsage={showSerialTokenUsage}
            serialRetryModelInfo={serialRetryModelInfo}
            deferOlderSerialExecutions={deferOlderSerialExecutions}
            isSerialExecution={isSerialExecution}
            isSerialWorking={isSerialWorking}
            isMainViewWorking={isMainViewWorking}
            isMainViewCompacting={isMainViewCompacting}
            pendingRequest={pendingRequest}
            compactingAttempts={compactingAttempts}
            activity={activity}
            publicationWorking={publicationWorking}
            publicationWorkingLabel={publicationWorkingLabel}
            hasCompletedPublication={hasCompletedPublication}
            completed={completed}
            footerSummaryActions={footerSummaryActions}
            detailsPanelOpen={detailsPanelOpen}
            toggleDetailsPanel={toggleDetailsPanel}
            handleWorkspaceDetailsBeforeToggle={handleWorkspaceDetailsBeforeToggle}
            handleWorkspaceDetailsAfterToggle={handleWorkspaceDetailsAfterToggle}
            foregroundExecutionReady={foregroundExecutionReady}
            executionSteers={executionSteers}
            liveSteers={liveSteers}
            fallbackSteersFor={fallbackSteersFor}
            renderSteerBubble={renderSteerBubble}
            handleExpandableContentChange={handleExpandableContentChange}
            handleExecutionOutputReady={handleExecutionOutputReady}
            handleExecutionLoadingChange={handleExecutionLoadingChange}
            handleAttemptCompacting={handleAttemptCompacting}
            effectiveCardsCollapsed={effectiveCardsCollapsed}
            cardsTransition={cardsTransition}
            canEditInlineSteer={canEditInlineSteer}
            handleEditInlineSteer={handleEditInlineSteer}
            handleInlineUserTurns={handleInlineUserTurns}
            plannerMessages={plannerMessages}
            plannerFollowUps={plannerFollowUps}
            savedPlannerIds={savedPlannerIds}
            savedPlannerKey={savedPlannerKey}
            savedPlannerViewKey={savedPlannerViewKey}
            useSavedPlanner={useSavedPlanner}
            savedPlannerShowsUserTurns={savedPlannerShowsUserTurns}
            skipFirstPersistedTurn={skipFirstPersistedTurn}
            plannerActivityRunning={plannerActivityRunning}
            livePlanningId={livePlanningId}
            reviewPlannerIds={reviewPlannerIds}
            plannerSourceFallbacks={plannerSourceFallbacks}
            plannerRowHeightsRef={plannerRowHeightsRef}
            conversationScrollStateRef={conversationScrollStateRef}
            updatePlannerRestoredScroll={updatePlannerRestoredScroll}
            setPlannerHistoryCompacting={setPlannerHistoryCompacting}
            setPlannerHistoryLoading={setPlannerHistoryLoading}
            setReadySavedPlannerKey={setReadySavedPlannerKey}
            setReadySavedPlannerViewKey={setReadySavedPlannerViewKey}
            setSavedPlannerRecord={setSavedPlannerRecord}
            plannerEdits={plannerEdits}
            renderLivePlanner={renderLivePlanner}
            livePlannerItems={livePlannerItems}
            displayedLivePlannerItems={displayedLivePlannerItems}
            pendingPlannerSteers={pendingPlannerSteers}
            onPlannerQueueAction={onWithdrawMessages ? (id, action) => actOnQueuedMessage(undefined, id, action) : undefined}
            showPlannerDetails={showPlannerDetails}
            plannerTurnHistory={plannerTurnHistory}
            planningFailure={planningFailure}
            showExecutionOverview={showExecutionOverview}
            hidePlannerResultCards={hidePlannerResultCards}
            setSelected={setSelected}
            setSelectedMergerId={setSelectedMergerId}
            editingMessage={editingMessage}
            editPrefillText={editPrefillText}
            onEditPrefillTextChange={onEditPrefillTextChange}
            onEditMessage={onEditMessage}
            onCancelEditMessage={onCancelEditMessage}
            onEditMessageSubmit={onEditMessageSubmit}
            onSwitchMessageVersion={onSwitchMessageVersion}
            onSendMessage={onSendMessage}
            locked={locked}
            followUpQueue={followUpQueue}
            onCancelFollowUp={onCancelFollowUp}
            composerKey={composerKey}
            composerDrafts={composerDrafts}
            composerDraftKey={composerDraftKey}
            handleComposerChange={handleComposerChange}
            handleSendMessageWithScroll={handleSendMessageWithScroll}
            onInterrupt={onInterrupt}
            restoreUncommittedSteerDrafts={restoreUncommittedSteerDrafts}
            withdrawMessages={withdrawMessages}
            sendQueuedMessage={sendQueuedMessage}
            canContinueNode={canContinueNode}
            continueNode={continueNode}
            canRetryPublication={canRetryPublication}
            retryPublication={retryPublication}
            onContinuePlanner={onContinuePlanner}
            mainComposerDisabled={mainComposerDisabled}
          />
        )}
      </div>

      {hasGraphPane && graphPaneCollapsed && (
        <button
          type="button"
          className="graph-pane-expand"
          ref={focusGraphPaneToggle}
          aria-label={t("展开执行拓扑图")}
          aria-expanded={false}
          onClick={expandGraphPane}
        >
          <ChevronLeft size={18} aria-hidden="true" />
        </button>
      )}

      {graphMenu && createPortal(
        <div className="context-menu" role="menu" style={{
          left: Math.max(8, Math.min(graphMenu.x, window.innerWidth - 180)),
          top: Math.max(getDesktopTitlebarInset() + 8, Math.min(graphMenu.y, window.innerHeight - 50)),
        }} onClick={event => event.stopPropagation()}>
          <button type="button" role="menuitem" className="context-menu-item"
            disabled={!state.runId || state.runId.startsWith("pending-") || locked || isPlanning || publishing || publicationFailed
              || state.phase === "followup" || state.phase === "launching_result" || (state.mergers ?? []).some(merger => merger.status === "running")
              || (!state.approved && !["awaiting_approval", "rejected"].includes(state.phase)
                && !(state.phase === "completed" && state.graph.nodes.length === 0))}
            onClick={() => {
              setGraphMenu(null);
              creationRunRef.current = state.runId;
              setSelected("");
              setSelectedMergerId("");
              setCreatingNode(true);
              setNarrowGraphVisible(false);
            }}>
            <Plus size={14} /><span>{t("新建节点")}</span>
          </button>
        </div>, document.body,
      )}
      <GraphRightPane
        layout={{ showRightPane, hasGraphPane, showingChangesPane, isResizing, splitRatio,
          reduceMotion, graphViewportKey, changesOverlaySettled }}
        graph={{
          state, draftFeedbackEnabled: config.feedbackEnabled ?? false,
          paneRef: graphPaneRef, canvasRef: graphCanvasRef, onOpenEditor,
          canvas: {
            nodes, edges, nodeTypes, edgeTypes, tokens, planning: isPlanning, canvasRef: graphCanvasRef,
            savingNodeId,
            onSelect: selectGraphNode, onPaneContextMenu: openGraphMenu,
          },
        }}
        changes={{ review: fileReview, onClose: closeChangesPane, onEntered: handleChangesOverlayEntered }}
        footer={{
          completed, activityStatus, publicationWorking, publicationMerging, publicationFailedNow,
          publicationErrorText, publicationTarget, graphPhase, footerStatusKey, footerControlKey,
          resumingPausedWork, hasOtherFailures, canContinue, controlPending, locked, isPlanning,
          publishing, publicationFailed, onRetryPublication: retryPublication, onOpenApproval,
          onReject: () => onControl("reject"),
          onToggleExecution: () => {
            const action = canContinue ? "resume" : "pause";
            if (action === "pause") restoreUncommittedSteerDrafts();
            setControlPending(action);
            onControl(action);
          },
        }}
        setGraphResizerRef={setGraphResizerRef}
        onStartResize={handleStartResize}
        onResizeKeyDown={handleResizeKeyDown}
        onResetResizer={handleResetResizer}
        onExitComplete={() => {
          setRightPaneClosingRunKey(null);
          setGraphPane(current => current.collapsed ? { ...current, generation: current.generation + 1 } : current);
        }}
      />
    </section>
    </WorkspaceImageProvider>
  );
});

GraphWorkbench.displayName = "GraphWorkbench";

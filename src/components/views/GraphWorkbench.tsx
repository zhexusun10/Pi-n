import { t, localizeError } from "../../i18n";
import React, { useRef, useState, useEffect, useLayoutEffect, useCallback, useMemo } from "react";
import { createPortal } from "react-dom";
import { GraphCanvas } from "../graph/GraphCanvas";
import { useGraphViewport } from "../../hooks/useGraphViewport";
import { useStableCallback } from "../../hooks/useStableCallback";
import {
  Code2, ArrowLeft, Play, Pause, Compass, ArrowDown, Clock, Loader2, ChevronsDownUp, ChevronsUpDown,
  AlertCircle, ChevronLeft, Plus,
} from "lucide-react";
import { motion, AnimatePresence, useReducedMotion } from "motion/react";
import {
  Snapshot, PlanRouteType, PlanMode, WorkspaceDirectory, Config, ManualNodeRequest, Execution,
  PlanningSummary, TranscriptItem, ChatMessage, ImageAttachment, RuntimeActivity,
  OpenWorkspaceFileRequest, GraphEvent,
} from "../../types";
import { graphCardIds, selectedMergerNode } from "../../lib/graphNodeIdentity";
import { createUuid } from "../../lib/uuid";
import { PromptBox, type PromptBoxSubmitOptions } from "../ui/chatgpt-prompt-input";
import type { ConfirmModalState } from "../modals/ConfirmModal";
import { MarkdownRenderer } from "../MarkdownRenderer";
import { WorkspaceImageProvider } from "../WorkspaceImages";
import { indexOriginalImagePathsFromEvents } from "../../services/originalImagePreview";
import { EditableUserBubble, StreamingAssistantBubble } from "./ChatBubbles";
import { NodeTaskCard } from "./NodeTaskCard";
import { CreateNodeForm } from "./CreateNodeForm";
import { getMergerSystemPrompt } from "../../services/mergerPrompt";
import { runtimeService } from "../../services/runtime";
import { getDesktopTitlebarInset, isMacosPlatform } from "../../services/apiBase";
import { deduceRouteType, shouldShowRouteBadge } from "../../services/executionRoute";
import { activeLocalNodeMessages, activeNodeConversationEvents, buildConversationTurns, claimRecordedTurns, nodeConversationExecutions, executionIdForMessage, versionIndexForEdit, versionsForEdit, type ConversationExecution } from "../../services/conversationBranch";
import { isNodeWorking, nodeDependenciesCompleted } from "../../lib/nodeWorking";
import { resolveGraphPhase } from "../../lib/graphPhase";
import { ComposerDrafts, type RecalledMessage } from "../../services/composerDrafts";
import { projectLiveSteerWithdrawals, projectWithdrawnSteers, inlineSteerKey, isUncommittedSteer, liveSteerConsumed, nodeInstructionText, numberSteers, steerFallbackPosition, steerRollbackKey, type InlineSteerAttachment, type InlineUserTurnWindow, type LiveSteerMarker } from "../../lib/pendingSteers";
import { ThinkingCard } from "../ThinkingCard";
import { ActivitySummaryRow } from "../ActivitySummaryRow";
import { useCollapseCards } from "../../services/displayPreferences";
import { ExecutionTimeTookText, formatSessionStartTime } from "../ExecutionTimeTook";
import { SessionTokenUsage } from "../SessionTokenUsage";
import { formatTokenCount, formatCacheHitRate, consumedTokenCount, attemptSessionContext, sessionContext, sessionTokenUsage } from "../../utils/tokenUsage";
import { ExecutionTranscript, ExecutionTranscriptPlaceholder } from "../ExecutionTranscript";
import { settleInterruptedItems } from "../../services/transcriptSettle";
import { activePlannerOutput, plannerConversationEdits, plannerHistoryIds, plannerOutputStartsAtActiveGoal, reviewPlanningIds } from "../../lib/plannerOutput";
import { cachedPlanningOutput } from "../../services/transcriptCache";
import { shouldDeferOlderExecutions } from "../../services/transcriptPaging";
import { firstPlannerUserIsSteer, plannerHistoryMessageSources, plannerUserTurns, skipsFirstPersistedTurn, withoutLiveFirstTurn } from "../../services/plannerUserTurns";
import { plannerSteerRows, planningOutputSteerIds, type PlannerSteerRow } from "../../services/plannerSteers";
import { executionSessionTiming, executionSessionUsageThrough, mergePlannerTurns, plannerTurnSummaries } from "../../services/sessionMetrics";
import { PlanningActivity } from "../PlanningActivity";
import { phaseText } from "../graph/TaskNode";
import { useAnimatedNodes } from "../../hooks/useAnimatedNodes";
import {
  CHANGES_SPLIT_RATIO_STORAGE_KEY,
  DEFAULT_CHANGES_SPLIT_RATIO,
  DEFAULT_SPLIT_RATIO,
  SPLIT_RATIO_STORAGE_KEY,
  useWorkbenchResizer,
} from "../../hooks/useWorkbenchResizer";
import { graphFeedbackEnabled } from "../../hooks/useGraphElements";
import { PlannerTranscript } from "../PlannerTranscript";
import { resolveExecutionModelAndThinking, resolveRetryModelAndThinking } from "../../modelConfig";
import { AnimatedUserTurn } from "../AnimatedUserTurn";
import { useWorkspaceChanges } from "../../hooks/useWorkspaceChanges";
import { WorkspaceChangesPane, WorkspaceChangesTrigger } from "../changes/WorkspaceChangesPanel";
import { useExecutionOverview } from "../../services/displayPreferences";
import { GraphPanePresence, ChangesOverlayPresence, FooterStatusLabel, FooterControlsGroup, FooterProgressLabel } from "./workbench/PaneMotion";
import { NodeErrorPanel, ExecutionRecordHeader } from "./workbench/ExecutionRecord";
import { WorkspaceDetailsPanel } from "./workbench/WorkspaceDetailsPanel";
import { useSerialConversation } from "./workbench/useSerialConversation";
import { PlannerSessionDetails } from "./workbench/PlannerSessionDetails";
import { ExecutionOverview } from "./workbench/ExecutionOverview";
import { useConversationViewport } from "./workbench/useConversationViewport";

/** Stable default so an omitted rollback set never invalidates the memos. */
const EMPTY_ID_SET: ReadonlySet<string> = new Set();
/** Stable empty transcript window so a view switch cannot invalidate memos. */
const EMPTY_INLINE_USER_TURNS: Record<string, InlineUserTurnWindow> = {};

function steerShortcutHint(): string {
  const modifier = isMacosPlatform() ? "Option" : "Alt";
  return t("{0} + Q 撤回排队消息 · {0} + S 打断工具并发送", modifier);
}

function plannerSteerLabel(row: PlannerSteerRow): string {
  switch (row.status) {
    case "submitting": return t("正在提交消息…");
    case "submitted": return t("已提交，等待 Planner 确认…");
    case "queued": return t("已排队，等待当前步骤结束");
    case "accepted": return t("Planner 已接收，等待处理");
    case "consumed": return t("Planner 已取出，正在显示对话…");
    case "handled": return t("已由扩展处理，未必进入对话");
    case "failed": return row.error ? t("提交失败：{0}", localizeError(row.error)) : t("提交失败");
    case "unknown": return t("送达状态未知；请检查对话后再重试");
    // A newer backend may report a state this build does not name yet; never
    // leave the status line silently blank.
    default: return t("送达状态未知；请检查对话后再重试");
  }
}

function nodeCompletionStatusText(activity: RuntimeActivity[], node?: string): string | undefined {
  const completion = activity.find(item => item.kind === "node_finalize" &&
    (!node || item.nodes.includes(node)));
  if (!completion) return undefined;
  switch (completion.phase) {
    case "snapshot": return t("正在保存节点快照");
    case "environment": return t("正在保存节点运行环境");
    default: return t("正在保存节点结果");
  }
}

function publicationActivityStatusText(activity: RuntimeActivity[]): string | undefined {
  switch (activity.find(item => item.kind === "publication")?.phase) {
    case "capture": return t("正在准备发布用的源快照");
    case "compose": return t("正在合并节点结果以发布");
    case "verify_source": return t("正在核对源目录以发布");
    case "write": return t("正在写回工作文件夹");
    case "verify_result": return t("正在验证发布结果");
  }
}

/** Transient I/O status takes precedence over the durable phase copy. */
function activityStatusText(activity: RuntimeActivity[]): string | null {
  if (!activity.length) return null;
  const byKind = (kind: string) => activity.find(item => item.kind === kind);
  const prepare = byKind("workspace_prepare");
  if (prepare) {
    // Preparation also covers reused workspaces, validation and environments.
    // Missing/unknown phases (including mixed concurrent stages) do not imply
    // copying. Keep the label generic unless the backend names a specific step.
    switch (prepare.phase) {
      case "copy":
        return t("正在复制节点工作区");
      case "conflict":
        return t("正在准备节点工作区（解决合并冲突）");
      default:
        return t("正在准备节点工作区");
    }
  }
  if (byKind("source_materialize")) return t("正在建立临时 Git 快照（首次收录项目文件）");
  if (byKind("source_capture")) return t("正在记录 Git 源快照");
  return nodeCompletionStatusText(activity) ?? null;
}

/** Planner positions persist within a Conversation; Node views reopen at the
 * newest output, reusing recent bounded byte windows when available. */
interface GraphWorkbenchProps {
  state: Snapshot;
  transcriptRunId?: string;
  composerDrafts?: ComposerDrafts;
  activity?: RuntimeActivity[];
  routeType: PlanRouteType;
  initialPlanMode?: PlanMode;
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
  onInterrupt?: (targetNode?: string) => void;
  onWithdrawMessages?: (node: string | undefined, requestId: string) => Promise<RecalledMessage[]>;
  isPlanning: boolean;
  plannerStream: any;
  recoveredPlanningId?: string;
  onSendMessage: (val: string, options?: PromptBoxSubmitOptions) => boolean | void | Promise<boolean>;
  onContinuePlanner?: () => boolean | void | Promise<boolean | void>;
  onEditMessageSubmit?: (msg: ChatMessage, newText: string, selectedVersion?: number) => boolean | void | Promise<boolean | void>;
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

/** Snapshot commits shown inline in the details panel.
 *
 * Only a short prefix is displayed so the before/after pair stays on one line,
 * and the panel stays tooltip-free; an empty value is a state, not a missing
 * commit, so it keeps the caller's wording instead of a hash.
 */
function shortCommit(hash: string | null | undefined, empty: string): string {
  if (!hash) return empty;
  return hash.length > 8 ? hash.slice(0, 8) : hash;
}

export const GraphWorkbench: React.FC<GraphWorkbenchProps> = React.memo(({
  state: sourceState,
  transcriptRunId = sourceState.runId,
  composerDrafts: suppliedDrafts,
  activity = [],
  routeType,
  initialPlanMode,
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
  const cardIds = useMemo(() => graphCardIds(state.graph), [state.graph.nodes]);
  const mergerConversation = selectedMergerNode(state.graph, state.mergers, selected, selectedMergerId, cardIds);
  const publicationMergerSelected = mergerConversation === "merger";
  const selectedPublicationMerger = useMemo(() => {
    if (!publicationMergerSelected) return undefined;
    const publicationMergers = (state.mergers ?? []).filter((item) => item.node === "merger");
    const running = publicationMergers.find(item => item.status === "running");
    if (running && (!selectedMergerId || !publicationMergers.some(m => m.id === selectedMergerId && m.status === "running"))) {
      return running;
    }
    return publicationMergers.find((item) => item.id === selectedMergerId) ?? publicationMergers.at(-1);
  }, [publicationMergerSelected, selectedMergerId, state.mergers]);

  // A node-composition merger also has its own independent card identity and conversation.
  const isNodeMergerSelected = mergerConversation?.startsWith("merge:") ?? false;
  const nodeMergerTarget = isNodeMergerSelected ? mergerConversation!.slice(6) : "";
  const selectedNodeMerger = useMemo(() => {
    if (!isNodeMergerSelected) return undefined;
    const targetMergers = (state.mergers ?? []).filter((item) => item.node === `merge:${nodeMergerTarget}`);
    const running = targetMergers.find(item => item.status === "running");
    if (running && (!selectedMergerId || !targetMergers.some(m => m.id === selectedMergerId && m.status === "running"))) {
      return running;
    }
    return targetMergers.find((item) => item.id === selectedMergerId) ?? targetMergers.at(-1);
  }, [isNodeMergerSelected, selectedMergerId, nodeMergerTarget, state.mergers]);

  const selectedMerger = publicationMergerSelected
    ? selectedPublicationMerger
    : (isNodeMergerSelected ? selectedNodeMerger : undefined);
  const selectedMergerRunning = selectedMerger?.status === "running";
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
    }, replacement);
  }, []);
  const canEditInlineSteer = Boolean(onEditMessageSubmit) && !locked;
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
  const fallbackSteersFor = (exec: ConversationExecution, steers: ChatMessage[], markers: LiveSteerMarker[], expanded: boolean) => {
    if (exec.historyEndOffset !== undefined) return [];
    const running = exec.status === "running";
    if (!running && expanded && loadingExecutionIds.has(exec.id) && !inlineUserTurns[exec.id]) return [];
    const stopped = !running && stoppedIds.has(exec.id);
    return steers.map(steer => ({
      steer, position: steerFallbackPosition(steer, inlineUserTurns, running, expanded,
        markers.find(item => item.key === inlineSteerKey(steer)), stopped),
    }));
  };
  const renderSteerBubble = (steer: ChatMessage) => (
    <div key={steer.id} className="chat-message-row user planner-follow-up queued-steer-message">
      <EditableUserBubble
        text={nodeInstructionText(steer.text)}
        images={steer.images}
        files={steer.files}
        editing={editingMessage?.id === steer.id}
        draft={editPrefillText ?? ""}
        onDraftChange={onEditPrefillTextChange ?? (() => { })}
        onEdit={onEditMessage && (selectedMerger || steer.delivery !== "node_messaged") &&
          // A queued turn is not in Pi's tree yet. Pause returns unread text to
          // the composer; only consumed turns can use historical branching.
          !([...state.executions, ...(state.mergers ?? [])].some(exec =>
            exec.id === steer.executionId && exec.status === "running") && isUncommittedSteer(steer, inlineUserTurns))
          ? () => { setEditingTaskNode(""); onEditMessage(steer) }
          : undefined}
        onCancel={() => onCancelEditMessage?.()}
        onSend={(value) => onEditMessageSubmit ? onEditMessageSubmit(steer, value) : onSendMessage(value)}
        disabled={locked}
        versions={steer.versions}
        currentVersionIndex={steer.currentVersionIndex}
        onSwitchVersion={(idx) => onSwitchMessageVersion?.(steer, idx)}
      />
      {isUncommittedSteer(steer, inlineUserTurns) && <div className="planner-steer-state">
        {t("已排队，等待当前步骤结束")} · {steerShortcutHint()}
      </div>}
    </div>
  );

  const [mergerPrompts, setMergerPrompts] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!selectedMerger?.id || !state.runId) return;
    const mergerId = selectedMerger.id;
    if (mergerPrompts[mergerId]) return;

    let cancelled = false;
    runtimeService.getMergerPrompt(state.runId, mergerId)
      .then((prompt) => {
        if (!cancelled && prompt) {
          setMergerPrompts((prev) => ({ ...prev, [mergerId]: prompt }));
        }
      })
      .catch(() => { });

    return () => {
      cancelled = true;
    };
  }, [selectedMerger?.id, state.runId, mergerPrompts]);

  const nodeMergerPrompt = useMemo(() => {
    // Publication can be an intermediate handoff or the final delivery. Wait
    // for its recorded backend prompt instead of guessing from the user's goal.
    if (!isNodeMergerSelected) return "";
    const targetTask = state.graph.nodes.find((item) => item.id === nodeMergerTarget)?.task || "";
    return getMergerSystemPrompt(targetTask);
  }, [isNodeMergerSelected, nodeMergerTarget, state.graph.nodes]);

  const activeMergerPrompt = (selectedMerger?.id ? mergerPrompts[selectedMerger.id] : undefined) || nodeMergerPrompt;

  const selectedNode = (isNodeMergerSelected
    ? { id: selected, task: activeMergerPrompt }
    : state.graph.nodes.find((item) => item.id === selected))
    ?? (selectedPublicationMerger ? { id: cardIds.publication, task: activeMergerPrompt } : undefined);
  const selectedState = selectedNode && !publicationMergerSelected && !isNodeMergerSelected
    ? state.nodes[selectedNode.id]
    : undefined;
  // Publication Mergers record their steered turns under the literal node name
  // "merger", while node Mergers record under `merge:<node>`.
  const conversationNode = publicationMergerSelected
    ? "merger"
    : isNodeMergerSelected
      ? `merge:${nodeMergerTarget}`
      : (selectedNode?.id ?? "");
  const selectedNodeLabel = publicationMergerSelected
    ? t("publication merger")
    : isNodeMergerSelected
      ? t("merger · {0}", nodeMergerTarget)
      : (selectedNode?.id ?? "");
  const selectedMergerContinuable = !!selectedMerger && !selectedMergerRunning &&
    (selectedMerger.node === "merger" || selectedMerger.status === "failed");
  const nodeMessages = useMemo(() => {
    if (!selectedNode) return [];
    const mergerConversation = !!selectedMerger;
    const conversationExecutions = mergerConversation ? state.mergers ?? [] : state.executions;
    const conversationExecutionIds = new Set(conversationExecutions
      .filter(execution => execution.node === conversationNode).map(execution => execution.id));
    const localMessages = effectiveMessages.filter((msg) => msg.role === "user" && msg.node === conversationNode &&
      msg.runId === state.runId &&
      (mergerConversation ? msg.conversationKind === "merger" : msg.conversationKind !== "merger"));
    const local = mergerConversation
      ? localMessages
      : activeLocalNodeMessages(localMessages, state, conversationNode, false);
    const localRemaining = [...local];
    const activeEvents = (mergerConversation ? state.events : activeNodeConversationEvents(state, conversationNode)).filter((event) => {
      if (mergerConversation) {
        return event.type === "steered" && event.node === conversationNode &&
          !!event.execution_id && conversationExecutionIds.has(event.execution_id);
      }
      if (event.type === "steered") {
        return event.node === conversationNode && !!event.execution_id && conversationExecutionIds.has(event.execution_id);
      }
      if (event.type === "node_messaged") return event.node === conversationNode && state.graph.nodes.some(node => node.id === conversationNode);
      if (event.type === "invalidated") return event.human && event.target === conversationNode && state.graph.nodes.some(node => node.id === conversationNode);
      if (event.type === "conversation_edited") return !event.first_turn && event.target === conversationNode &&
        event.nodes?.includes(conversationNode) && conversationExecutionIds.has(event.from_execution_id ?? "");
      return false;
    });
    const matchedLocals = claimRecordedTurns(localRemaining, activeEvents);
    const recorded = activeEvents.map((event): ChatMessage => {
      const matchingLocal = matchedLocals.get(event.sequence);
      return {
        id: matchingLocal?.id ?? `event-${event.sequence}`, parentId: null, role: "user",
        text: event.instruction || "", images: event.images, files: matchingLocal?.files, node: conversationNode, runId: state.runId,
        executionId: executionIdForMessage(state, event), steerRequestId: event.request_id,
        pendingExecution: state.nodes[conversationNode]?.pendingMessages?.some(message => message.sequence === event.sequence),
        versions: event.type === "conversation_edited" ? versionsForEdit(state, event) : matchingLocal?.versions,
        currentVersionIndex: event.type === "conversation_edited" ? versionIndexForEdit(state, event) : matchingLocal?.currentVersionIndex,
        delivery: event.type === "node_messaged" || event.type === "steered" ? event.type : undefined,
      };
    });
    return numberSteers([...recorded, ...localRemaining]).filter(message => {
      const key = steerRollbackKey(message);
      return !key || !rolledBackSteerKeys.has(key);
    });
  }, [selectedNode?.id, conversationNode, effectiveMessages, state.runId, state.events, rolledBackSteerKeys]);
  const attempts = useMemo(() => {
    if (!selectedNode) return [];
    if (publicationMergerSelected) {
      return (state.mergers ?? []).filter((item) => item.node === "merger").sort((a, b) => a.startedAt - b.startedAt);
    }
    if (isNodeMergerSelected) {
      return (state.mergers ?? []).filter((item) => item.node === `merge:${nodeMergerTarget}`).sort((a, b) => a.startedAt - b.startedAt);
    }
    return nodeConversationExecutions(state, selectedNode.id).sort((a, b) => a.startedAt - b.startedAt);
  }, [selectedNode?.id, publicationMergerSelected, isNodeMergerSelected, nodeMergerTarget, state.executions, state.supersededExecutionIds, state.mergers]);
  const execution: Execution | undefined = selectedMerger ?? attempts.find((item) => item.id === attemptId) ?? attempts[attempts.length - 1];
  // Session details describe the Pi session, not one attempt: follow-ups and
  // retries resume the same session file, so its clock accumulates too.
  const allExecutions = useMemo(() => [...state.executions, ...(state.mergers ?? [])], [state.executions, state.mergers]);
  const executionSession = useMemo(() => executionSessionTiming(allExecutions, execution), [allExecutions, execution]);
  // The backend reports one total per session; an older attempt instead shows
  // only the usage accumulated through that attempt. A partial prefix would be
  // misleading, so token details are omitted when any usage is missing.
  const executionUsageThrough = useMemo(() => executionSessionUsageThrough(allExecutions, execution),
    [allExecutions, execution]);
  const executionUsage = executionUsageThrough.latest
    // The backend's session total is authoritative when present; otherwise
    // use a complete per-attempt prefix.
    ? (sessionTokenUsage(state.runMetrics?.sessionUsage, execution?.sessionId)
      ?? (executionUsageThrough.complete ? executionUsageThrough.usage : undefined))
    : executionUsageThrough.usage;
  const executionContext = executionUsageThrough.latest
    ? (sessionContext(state.runMetrics?.sessionContext, execution?.sessionId)
      ?? attemptSessionContext(execution?.metrics))
    : attemptSessionContext(execution?.metrics);
  const showExecutionTokenUsage = !execution || executionUsageThrough.latest || executionUsageThrough.complete;
  const isMerger = publicationMergerSelected || isNodeMergerSelected;
  // Before the first execution, the task at the top is the newest information.
  // Count superseded executions too: an edited node is not a never-run node.
  const isUnrunNode = !!selectedNode && !isMerger &&
    !state.executions.some(item => item.node === selectedNode.id);
  const snapshotModelInfo = useMemo(() => {
    if (!execution) return null;
    return resolveExecutionModelAndThinking(
      execution,
      isMerger,
      state.config || config,
      envOverrides,
      // Recorded metrics identify finished attempts; live attempts fall back to
      // this node's override so per-node models do not appear as the default.
      state.nodes[execution.node]?.modelConfig
    );
  }, [execution, isMerger, state.nodes, state.config, config, envOverrides]);
  const retryModelInfo = !isMerger
    ? resolveRetryModelAndThinking(execution, attempts.at(-1)?.id, selectedState, state.config || config, envOverrides)
    : null;
  const nodeTaskText = selectedNode?.task ?? "";
  const latestNodeMessage = nodeMessages.length > 0 ? nodeMessages[nodeMessages.length - 1] : undefined;
  // Keep each human turn in the same conversation as its Pi execution. A
  // steer is attached to the running execution; a continuation carries the
  // newly-created execution id. Neither case creates a separate UI session.
  const nodeTurns = useMemo(() => {
    if (!selectedNode) return [];
    type NodeTurn = {
      id: string;
      isInitial: boolean;
      userMessage?: ChatMessage;
      /** Steers delivered while this turn's execution was live. They belong
       * above that execution's transcript, not in a turn of their own. */
      steerMessages?: ChatMessage[];
      executions: ConversationExecution[];
    };
    return buildConversationTurns<NodeTurn>({
      initialTurn: {
        id: `turn-0-${selectedNode.id}`,
        isInitial: true,
        // A replacement for a Steer/follow-up owns its new execution even when
        // the abandoned attempt was the session's first execution.
        executions: attempts[0] && !nodeMessages.some(message => message.delivery !== "steered" && message.executionId === attempts[0].id)
          ? [attempts[0]] : [],
      },
      messages: nodeMessages,
      executions: attempts,
      allowSteerContinuation: !!selectedMerger,
      createFollowUpTurn: (message, executions) => ({
        id: message.id,
        isInitial: false,
        userMessage: message,
        executions,
      }),
    });
  }, [selectedNode?.id, selectedMerger?.id, attempts, nodeMessages]);
  // While a merger is selected its own process decides the working state, not
  // the node status that covers the whole preparation/execution cycle.
  const selectedDependenciesCompleted = !selectedNode ||
    nodeDependenciesCompleted(state.graph, state.nodes, selectedNode.id);
  const isSelectedNodeWorking = selectedMerger
    ? !!selectedMergerRunning || (!!pendingRequest && selectedMerger.status !== "completed" && selectedMerger.status !== "failed")
    : isNodeWorking(selectedState?.status, execution, pendingRequest, latestNodeMessage,
      state.paused, selectedDependenciesCompleted, (selectedState?.pendingMessages?.length ?? 0) > 0);
  const isSelectedNodeCompacting = isSelectedNodeWorking &&
    !!execution?.id && !!compactingAttempts[execution.id];
  const latestNodeTurn = nodeTurns.at(-1);
  const waitingForNodeExecution = !!latestNodeTurn && latestNodeTurn.executions.length === 0 &&
    !latestNodeTurn.userMessage?.delivery && !latestNodeTurn.userMessage?.executionId && (isSelectedNodeWorking || pendingRequest);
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
  const backgroundReview = plannerStream.stage !== "planning" && state.events.some(event =>
    event.type === "planner_review_started" && event.planning?.planningId === state.planningId);
  const showLivePlanner = !backgroundReview && !recoveredPlanningId && (isPlanning ||
    ((plannerStream.runId === state.runId || (provisionalRunIdRef.current && (plannerStream.runId === provisionalRunIdRef.current || state.runId === provisionalRunIdRef.current))) && plannerStream.items?.length > 0));
  const savedPlannerId = recoveredPlanningId || (failedPlanning
    ? (failedPlanning.roles?.planner ? failedPlanning.planningId : undefined)
    : (routeType === "graph" ? state.planningId : undefined));
  // Keep the session's first start aligned with the accumulated `time took`:
  // Planner follow-ups resume one Pi session instead of starting a new clock.
  const plannerTurnHistory = useMemo(() => mergePlannerTurns(
    plannerTurnSummaries(state.events), [failedPlanning, state.planning]),
    [state.events, failedPlanning, state.planning]);
  // The panel also carries the planner's working indicator, so it must exist
  // for the whole live-planning window, before the summary reaches a snapshot.
  const showPlannerDetails = routeType !== "serial";
  // A failed turn's durable log can be missing or truncated: a provider may
  // reject the turn before Pi writes anything, while the live stream already
  // holds the user turn, its partial output and the error. Keep those rows
  // visible until the next turn or a reload retires the stream, and replay the
  // earlier turns without this one so the failed turn is not rendered twice.
  const failedLivePlanningId = !isPlanning && plannerStream.stage === "error"
    ? (failedPlanning?.planningId || state.planning?.planningId || state.planningId || "")
    : "";
  // A run owns one Planner conversation, although each planning attempt has
  // its own durable output log. Replay every recorded turn after a reload —
  // including aborted revision turns — excluding turns still live-streaming.
  const savedPlannerIds = useMemo(() => plannerHistoryIds({
    events: state.events,
    savedPlannerId,
    planning: isPlanning,
    live: Boolean(showLivePlanner),
    continuation: plannerStream.isContinuation,
    backgroundReview,
    recoveredPlanningId,
    routeType,
    representedIds: plannerStream.representedPlanningIds,
  }).filter(id => id !== failedLivePlanningId), [routeType, isPlanning, backgroundReview, recoveredPlanningId, state.events, savedPlannerId, showLivePlanner, plannerStream.isContinuation, plannerStream.representedPlanningIds, failedLivePlanningId]);
  const plannerEdits = useMemo(() => plannerConversationEdits(state.events), [state.events]);
  // A post-task review continues this Planner conversation as a new section:
  // the saved replay separates its durable output from the graph's turns.
  const reviewPlannerIds = useMemo(() => reviewPlanningIds(state.events), [state.events]);
  const savedPlannerKey = savedPlannerIds.join(":");
  const [readySavedPlannerKey, setReadySavedPlannerKey] = useState("");
  const [readySavedPlannerViewKey, setReadySavedPlannerViewKey] = useState("");
  const [savedPlannerRecord, setSavedPlannerRecord] = useState({ key: "", text: "" });
  const savedPlannerOutput = savedPlannerRecord.key === savedPlannerKey ? savedPlannerRecord.text
    : cachedPlanningOutput(transcriptRunId, savedPlannerIds);
  const plannerMessages = useMemo(() => effectiveMessages.filter((msg) => !msg.node || msg.node === "planner"), [effectiveMessages]);
  // Local messages can outlive this mount, while history initially loads only
  // the newest pages. Keep a known follow-up with its own revision rather than
  // appending it after newer replies until the older page is fetched.
  const plannerMessageSources = useMemo(() => plannerHistoryMessageSources(
    plannerMessages, plannerTurnHistory, savedPlannerIds, reviewPlannerIds,
  ), [plannerMessages, plannerTurnHistory, savedPlannerIds, reviewPlannerIds]);
  const plannerSourceFallbacks = useMemo(() => {
    const sources = new Map<string, ChatMessage[]>();
    for (const message of plannerMessages) {
      const source = plannerMessageSources.get(message.id);
      if (source) sources.set(source, [...(sources.get(source) ?? []), message]);
    }
    return sources;
  }, [plannerMessages, plannerMessageSources]);
  const livePlannerItems = useMemo(() => {
    const items = (plannerStream.items ?? []) as TranscriptItem[];
    // The first turn is always rendered above the transcript. A continuation
    // seeds the live stream with that same edited message, so keep the
    // canonical bubble instead of rendering it twice.
    const attachments = new Map(plannerMessages.filter(message => message.plannerSteerId).map(message => [message.id, message]));
    return withoutLiveFirstTurn(items, plannerMessages[0]?.id).map(item => {
      const message = attachments.get(item.id);
      return message ? { ...item, images: message.images ?? item.images, files: message.files } : item;
    });
  }, [plannerStream.items, plannerMessages]);
  const plannerActivityRunning = isPlanning || !!recoveredPlanningId;
  // The persisted running summary is the most recent turn. A foreground
  // Planner that has not emitted it yet must not borrow a previous turn's ID.
  const livePlanningId = plannerActivityRunning
    ? (state.planning?.status === "running" ? state.planning.planningId : recoveredPlanningId)
    : undefined;
  // Stale live rows outlive a dropped stream. Once this browser no longer owns
  // a live turn, an unterminated call can only have been interrupted; never
  // leave its spinner running forever while saved history is still loading.
  const displayedLivePlannerItems = useMemo(() => plannerActivityRunning
    ? livePlannerItems : settleInterruptedItems(livePlannerItems),
    [plannerActivityRunning, livePlannerItems]);
  // The history is also what tells the saved replay to skip the turn already
  // rendered as the conversation header. A header-only conversation still has
  // one persisted turn, so this must not short-circuit to an empty list or the
  // replay renders the goal a second time.
  const activeSavedPlannerOutput = useMemo(
    () => activePlannerOutput(savedPlannerOutput, plannerEdits, { firstPlanningId: savedPlannerIds[0], planningIds: savedPlannerIds }),
    [savedPlannerOutput, plannerEdits, savedPlannerIds],
  );
  const persistedTurnHistory = useMemo(() => plannerUserTurns(activeSavedPlannerOutput), [activeSavedPlannerOutput]);
  // Only hide an optimistic turn when the transcript really replays that turn.
  // A partial window that starts at a steer keeps the header out of history, so
  // skipping its first row would drop the user's message instead of a duplicate.
  const firstPersistedUserIsSteer = useMemo(() => firstPlannerUserIsSteer(activeSavedPlannerOutput), [activeSavedPlannerOutput]);
  const historyStartsAtBeginning = useMemo(
    () => plannerOutputStartsAtActiveGoal(activeSavedPlannerOutput, savedPlannerIds[0], plannerEdits),
    [activeSavedPlannerOutput, savedPlannerIds, plannerEdits],
  );
  const skipFirstPersistedTurn = historyStartsAtBeginning && !firstPersistedUserIsSteer &&
    skipsFirstPersistedTurn(persistedTurnHistory, plannerMessages[0]?.text);
  const persistedUserTurns = useMemo(() => skipFirstPersistedTurn
    ? persistedTurnHistory.slice(1) : persistedTurnHistory,
    [persistedTurnHistory, skipFirstPersistedTurn]);
  const remainingPersistedTurns = new Map<string, number>();
  for (const text of persistedUserTurns) {
    remainingPersistedTurns.set(text, (remainingPersistedTurns.get(text) ?? 0) + 1);
  }
  const effectiveRouteType = useMemo(() => {
    if (routeType !== "undecided") return routeType;
    return deduceRouteType(state);
  }, [routeType, state.planType, state.graph, state.events, state.planning]);

  const showRouteBadge = useMemo(() => {
    return shouldShowRouteBadge({
      initialPlanMode,
      plannerStream,
      state,
      routeType,
    });
  }, [
    initialPlanMode,
    plannerStream?.initialPlanMode,
    plannerStream?.stage,
    state.events,
    state.planning?.roles?.partition,
    routeType,
    state.planType,
  ]);
  const savedPlannerReady = savedPlannerIds.length > 0 && readySavedPlannerKey === savedPlannerKey;
  // Appending a turn must not hide already-visible history while its first
  // page loads. Readiness of the new turn still gates the live-to-saved handoff.
  const extendsReadyPlannerHistory = !!readySavedPlannerKey && savedPlannerKey.startsWith(`${readySavedPlannerKey}:`);
  const useSavedPlanner = savedPlannerIds.length > 0 &&
    (!showLivePlanner || savedPlannerReady || extendsReadyPlannerHistory || Boolean(plannerStream.isContinuation));
  // A failure (or a stop) leaves the live rows as the only complete record of
  // the turn, so the durable replay must not replace them until the next turn.
  const renderLivePlanner = showLivePlanner &&
    (isPlanning || Boolean(failedLivePlanningId) || !savedPlannerReady);
  // A saved transcript only replaces optimistic user turns while it actually
  // renders user rows; hiding a message the transcript suppresses would lose it.
  const savedPlannerShowsUserTurns = !isPlanning || backgroundReview || !!recoveredPlanningId
    || Boolean(plannerStream.isContinuation);
  const savedPlannerSteerIds = useMemo(() => planningOutputSteerIds(activeSavedPlannerOutput), [activeSavedPlannerOutput]);
  // Planner steer IDs are UUIDs generated by this client and appear only as
  // `msg-<uuid>` live rows. A normal continuation uses `msg-<timestamp>` (or
  // `msg-initial-goal`), so the format proves visibility even when this browser
  // did not create the local message (for example after a reload or in a
  // second tab). Assuming every `msg-` row is a steer would hide that row's
  // pending duplicate, but only by misclassifying ordinary turns.
  const steerIdFormat = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
  const visiblePlannerSteerIds = useMemo(() => {
    const ids = new Set<string>();
    if (renderLivePlanner) for (const item of livePlannerItems) {
      if (item.role !== "user" || !item.id.startsWith("msg-")) continue;
      const steerId = item.id.slice(4);
      if (steerIdFormat.test(steerId)) ids.add(steerId);
    }
    if (useSavedPlanner && savedPlannerShowsUserTurns) for (const id of savedPlannerSteerIds) ids.add(id);
    return ids;
  }, [renderLivePlanner, livePlannerItems, useSavedPlanner, savedPlannerShowsUserTurns, savedPlannerSteerIds]);
  const pendingPlannerSteers = useMemo(() => plannerSteerRows(state.events, plannerMessages, {
    planning: plannerActivityRunning, activePlanningId: livePlanningId, visibleIds: visiblePlannerSteerIds,
    revertedIds: revertedPlannerSteerIds,
  }), [state.events, plannerMessages, plannerActivityRunning, livePlanningId, visiblePlannerSteerIds, revertedPlannerSteerIds]);
  // A new user turn or any live Planner token makes the committed result cards
  // stale for the moment. Hide them until this turn settles, including while a
  // detached stream is recovered from durable output.
  const hidePlannerResultCards = isPlanning || !!recoveredPlanningId ||
    plannerStream.stage === "planning" || plannerStream.plannerThinkingActive ||
    Boolean(plannerStream.compacting);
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
  const collapseGraphPane = useCallback(() => {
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
  }, []);
  const expandGraphPane = useCallback(() => {
    graphPaneNeedsFocus.current = true;
    setGraphPane(current => ({ ...current, collapsed: false }));
  }, []);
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
    const unread = steers.filter(message => message.executionId !== undefined &&
      running.has(message.executionId) && isUncommittedSteer(message, inlineUserTurns));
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
  }, [routeType, serialTurns, nodeTurns, inlineUserTurns, state.executions, state.mergers, composerDrafts, composerDraftKey, onRollbackSteers, editingMessage, onCancelEditMessage]);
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
  const completedMergerReadOnly = selectedMerger?.status === "completed";
  // A disabled composer keeps an empty placeholder; an idle one invites typing.
  const nodeComposerDisabled = locked || !!editingMessage || !state.approved || completedMergerReadOnly ||
    (!!selectedMerger && !selectedMergerRunning && !selectedMergerContinuable);
  const mainComposerDisabled = !!editingMessage || (locked && !isPlanning);
  const withdrawMessages = onWithdrawMessages ? (requestId: string) =>
    onWithdrawMessages(selectedNode ? conversationNode : serialNode?.id, requestId) : undefined;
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
  const footerMotion = reduceMotion ? { duration: 0 } : { duration: 0.24, ease: [0.22, 1, 0.36, 1] as const };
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

  const {
    loadingExecutionIds, followSubmittedMessage, chatScrollRef, conversationPaneRef, handleChatScroll,
    wasLivePlanning, conversationRevealStyle, isConversationReady, initialFillPending, isUserScrolledUpRef,
    foregroundExecutionId, foregroundExecutionReady, collapsedAttemptIds, openedAttemptIds,
    isAttemptExpanded, handleToggleAttempt, handleExpandableContentChange, handleExecutionOutputReady,
    handleExecutionLoadingChange, effectiveCardsCollapsed, cardsTransition, toggleCardsCollapsed,
    handleWorkspaceDetailsBeforeToggle, handleWorkspaceDetailsAfterToggle, scrollBottomBtnRef,
    scrollToBottom, plannerRowHeightsRef, conversationScrollStateRef, updatePlannerRestoredScroll,
    setPlannerHistoryLoading, savedPlannerViewKey, failureNoticeRef,
  } = useConversationViewport({
    state, conversationViewKey, currentRunKey, selected, hasSelectedNode: Boolean(selectedNode), isUnrunNode, isPlanning,
    failedPlanning, hidePlannerResultCards, plannerStream, effectiveMessages, execution,
    foregroundExecution: routeType === "serial" ? serialExecutions.at(-1) : attempts.at(-1),
    routeType, showExecutionRecords, showExecutionOverview, savedPlannerCount: savedPlannerIds.length,
    savedPlannerKey, useSavedPlanner, readySavedPlannerViewKey, extendsReadyPlannerHistory, cardsCollapsed,
    layout: { showRightPane, workbenchRef, isResizing, splitRatio, reduceMotion },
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
    if (accepted !== false && composerDrafts.get(composerDraftKey) === submittedDraft &&
        composerDrafts.recall(composerDraftKey).images === submittedImages) {
      composerDrafts.delete(composerDraftKey);
      composerDrafts.setImages(composerDraftKey, []);
    }
    return accepted !== false;
  }, [onSendMessage, followSubmittedMessage, composerDrafts, composerDraftKey,
    routeType, state.graph.nodes, state.executions, state.events, selectedNode?.id, selectedMerger, effectiveMessages, inlineUserTurns, liveSteers]);

  const graphCanvasRef = useRef<HTMLDivElement>(null);
  const animatedNodes = useAnimatedNodes(nodes, state.runId);
  const graphViewportKey = `${currentRunKey}:${graphPane.generation}`;
  const { ready: isGraphReadyForRun, initialize: centerGraph, synchronize: synchronizeGraph, manualFit: manualGraphFit } = useGraphViewport(
    // Keep the exiting canvas painted. A completed exit gets a fresh viewport;
    // an interrupted exit instead reverses smoothly on the existing canvas.
    graphViewportKey, hasGraphPane, nodes, edges, isPlanning, graphCanvasRef,
  );

  const inNodeScope = !!selectedNode && routeType === "graph";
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

  const {
    summary: workspaceChangesSummary,
    isLoaded: workspaceChangesLoaded,
    refreshVersion: workspaceChangesRefreshVersion,
    loadingMore: workspaceChangesLoadingMore,
    remoteExhausted: workspaceChangesRemoteExhausted,
    refresh: refreshWorkspaceChanges,
    loadMore: loadMoreWorkspaceChanges,
  } = useWorkspaceChanges({
    state,
    // Scope by snapshot attempts rather than incrementally loaded transcript turns.
    scopedExecutions: inNodeScope ? attempts : null,
    isWorking: isCurrentViewWorking,
  });

  const changesViewScopeKey = inNodeScope ? `${state.runId}:${selectedNode}` : state.runId;
  const wasShowingChangesPaneRef = useRef(showingChangesPane);
  useEffect(() => {
    const opened = showingChangesPane && !wasShowingChangesPaneRef.current;
    wasShowingChangesPaneRef.current = showingChangesPane;
    if (opened) refreshWorkspaceChanges();
  }, [showingChangesPane, refreshWorkspaceChanges]);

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

  const changesPanelId = React.useId();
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
      const pane = graphPaneRef.current;
      if (pane) pane.style.setProperty("--graph-exit-width", `${pane.getBoundingClientRect().width}px`);
      if (!reduceMotion) setRightPaneClosingRunKey(currentRunKeyRef.current);
      setNarrowGraphVisible(false);
    }
    setChangesPaneRunKey(null);
  }, [reduceMotion]);

  const handleChangesOverlayEntered = useCallback(() => {
    setChangesOverlaySettled(true);
  }, []);

  const toggleChangesPane = useCallback(() => {
    if (changesPaneOpen && !graphPaneCollapsed) {
      closeChangesPane();
      return;
    }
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
  }, [changesPaneOpen, graphPaneCollapsed, closeChangesPane, currentRunKey, reduceMotion, workbenchRef]);

  const scopedAttemptIdsKey = useMemo(
    () => (inNodeScope ? attempts.map(execution => execution.id).join("\0") : ""),
    [inNodeScope, attempts],
  );
  const scopedChangeExecutionIds = useMemo(
    () => (inNodeScope && scopedAttemptIdsKey ? scopedAttemptIdsKey.split("\0") : undefined),
    [inNodeScope, scopedAttemptIdsKey],
  );
  const handleOpenChangedFile = useCallback((item: import("../../types").FileChangeItem) => {
    onOpenFile({
      runId: state.runId,
      path: item.path,
      ...(scopedChangeExecutionIds?.length ? { executionIds: scopedChangeExecutionIds } : {}),
      ...(item.nodes?.length ? { nodes: item.nodes } : {}),
    });
  }, [onOpenFile, state.runId, scopedChangeExecutionIds]);

  const changesTrigger = <WorkspaceChangesTrigger
    summary={workspaceChangesSummary}
    isLoaded={workspaceChangesLoaded}
    panelId={changesPanelId}
    isOpen={workspaceChangesLoaded && showingChangesPane}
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
  const footerSummaryActions = <>{changesTrigger}{collapseCardsTrigger}</>;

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
          <CreateNodeForm key={state.runId} state={state} feedbackEnabled={state.config ? (state.config.feedbackEnabled ?? false) : (config.feedbackEnabled ?? false)} busy={locked || isPlanning || publishing || publicationFailed || state.phase === "launching_result"}
            onCancel={() => { creationRunRef.current = ""; setCreatingNode(false); }}
            onRequestConfirmation={onRequestConfirmation}
            onSave={async (request) => {
              const runId = state.runId;
              const accepted = await onAddManualNode(runId, request);
              if (accepted && creationRunRef.current === runId) {
                creationRunRef.current = "";
                setCreatingNode(false);
                setSelectedMergerId("");
                setSelected(request.node.id);
              }
              return accepted;
            }} />
        ) : selectedNode && routeType === "graph" ? (
          <div className="initial-query-view" data-transcript-budget-key={conversationViewKey}>
            <div className="conversation-heading">
              <div className="heading-title-col">
                <h2 title={selectedNodeLabel}>{selectedNodeLabel}</h2>
              </div>
              {routeType === "graph" && (
                <button
                  type="button"
                  className="back-to-query-btn"
                  aria-label={t("返回规划对话")}
                  title={t("返回规划对话")}
                  onClick={() => { setSelected(""); setSelectedMergerId(""); }}
                >
                  <ArrowLeft size={16} />
                </button>
              )}
            </div>

            <div
              className={`initial-query-scroll ${isConversationReady ? "conversation-ready" : "conversation-preparing"}`}
              data-transcript-preparing={(!isConversationReady || initialFillPending) && !isUserScrolledUpRef.current ? "true" : undefined}
              data-transcript-following={!isUnrunNode && !isUserScrolledUpRef.current ? "true" : undefined}
              ref={chatScrollRef}
              onScroll={handleChatScroll}
              style={conversationRevealStyle}
            >
              <div className="chat-messages-stream">
                <NodeTaskCard
                  key={conversationViewKey}
                  taskText={nodeTaskText}
                  historyReady={!foregroundExecutionId || foregroundExecutionReady ||
                    (showExecutionRecords && collapsedAttemptIds.has(foregroundExecutionId))}
                  badgeText={isNodeMergerSelected || publicationMergerSelected ? t("Merger 系统提示词") : undefined}
                  editing={editingTaskNode === selectedNode.id}
                  draft={taskDraft}
                  onDraftChange={setTaskDraft}
                  onEdit={!isNodeMergerSelected && !publicationMergerSelected ? () => {
                    onCancelEditMessage?.();
                    setEditingTaskNode(selectedNode.id);
                    setTaskDraft(selectedNode.task);
                  } : undefined}
                  onCancel={() => setEditingTaskNode("")}
                  disabled={locked}
                  onSave={(value) => {
                    const first = attempts[0];
                    if (!first) {
                      void onUpdateUnstartedNodeTask(state.runId, selectedNode.id, selectedNode.task, value)
                        .then(accepted => { if (accepted) setEditingTaskNode(""); });
                      return;
                    }
                    if (state.approved) {
                      if (first && onEditMessageSubmit) {
                        const submitEdit = () => {
                          void Promise.resolve(onEditMessageSubmit({
                            id: `task-${selectedNode.id}`,
                            role: "user",
                            text: selectedNode.task,
                            node: selectedNode.id,
                            executionId: first.id,
                            runId: state.runId,
                          }, value)).then((accepted) => {
                            if (accepted !== false) setEditingTaskNode("");
                          });
                        };
                        if (selectedState?.status === "running" || attempts.some((attempt) => attempt.status === "running")) {
                          onRequestConfirmation({
                            title: t("节点正在执行"),
                            message: t("保存会停止该节点正在执行的进程，并从会话开头以新的任务目标重新运行。"),
                            confirmText: t("停止并修改"),
                            danger: true,
                            onConfirm: submitEdit,
                          });
                          return;
                        }
                        submitEdit();
                        return;
                      }
                      return;
                    }
                    // An unapproved graph with prior executions must not reset their history.
                    if (onEditMessageSubmit) {
                      void Promise.resolve(onEditMessageSubmit({
                        id: `task-${selectedNode.id}`, role: "user", text: selectedNode.task,
                        node: selectedNode.id, executionId: first.id, runId: state.runId,
                      }, value)).then(accepted => { if (accepted !== false) setEditingTaskNode(""); });
                    }
                  }}
                />

                {nodeTurns.map((turn, index) => {
                  const isWaitingExecution = waitingForNodeExecution && index === nodeTurns.length - 1;

                  return (
                    <React.Fragment key={turn.id}>
                      {turn.userMessage && (
                        <div className={`chat-message-row user${turn.isInitial ? "" : " planner-follow-up"}`}>
                          <EditableUserBubble
                            text={turn.userMessage.text.replace(/^\[@[^\]]+\]\s*/, "").trim()}
                            images={turn.userMessage.images}
                            files={turn.userMessage.files}
                            editing={editingMessage?.id === turn.userMessage.id}
                            draft={editPrefillText ?? ""}
                            onDraftChange={onEditPrefillTextChange ?? (() => { })}
                            onEdit={onEditMessage && (selectedMerger || turn.userMessage.delivery !== "node_messaged")
                              ? () => { setEditingTaskNode(""); onEditMessage(turn.userMessage!) }
                              : undefined}
                            onCancel={() => onCancelEditMessage?.()}
                            onSend={(value) => onEditMessageSubmit ? onEditMessageSubmit(turn.userMessage!, value) : onSendMessage(value)}
                            disabled={locked}
                            versions={turn.userMessage.versions}
                            currentVersionIndex={turn.userMessage.currentVersionIndex}
                            onSwitchVersion={(idx) => onSwitchMessageVersion?.(turn.userMessage!, idx)}
                          />
                        </div>
                      )}
                      {turn.executions.map((exec) => {
                        const isExpanded = !showExecutionRecords || isAttemptExpanded(exec, attempts.at(-1)?.id);
                        const ownedSteers = executionSteers(exec, turn.steerMessages ?? []);
                        const executionLiveSteers = liveSteers.filter(item => item.executionId === exec.id &&
                          ownedSteers.some(steer => inlineSteerKey(steer) === item.key));
                        const inlineSteerTexts = ownedSteers
                          .map(steer => nodeInstructionText(steer.text))
                          .filter(Boolean);
                        const inlineSteerRequestIds = ownedSteers
                          .map(steer => steer.steerRequestId)
                          .filter((id): id is string => !!id);
                        const inlineSteerAttachments: InlineSteerAttachment[] = ownedSteers
                          .filter(steer => steer.steerRequestId || steer.images?.length || steer.files?.length)
                          .map(steer => ({
                            requestId: steer.steerRequestId,
                            text: nodeInstructionText(steer.text),
                            inlineSteerOrdinal: steer.inlineSteerOrdinal ?? 0,
                            images: steer.images,
                            files: steer.files,
                          }))
                          .filter(steer => Boolean(steer.requestId || steer.text));
                        const fallbackSteers = fallbackSteersFor(exec, ownedSteers, executionLiveSteers, isExpanded);
                        return (
                          <React.Fragment key={exec.id}>
                            <div
                              className={`serial-execution-panel${showExecutionRecords ? " execution-record-panel" : ""}`}
                            >
                              {showExecutionRecords && (
                                <ExecutionRecordHeader execution={exec} expanded={isExpanded} onToggle={(e) => {
                                  const panel = e.currentTarget.closest<HTMLElement>(".serial-execution-panel");
                                  handleToggleAttempt(exec, attempts, panel);
                                }} />
                              )}
                              {/* A pending steer that predates the parsed transcript sits
                                  under the execution header. Unread steers after it join the
                                  conversation column so their turn rhythm matches the rest. */}
                              {fallbackSteers.filter(item => item.position === "before").map(item => renderSteerBubble(item.steer))}
                              {isExpanded && (
                                <div style={{ display: "flex", flexDirection: "column" }}>
                                  <ExecutionTranscript
                                    runId={state.runId}
                                    execution={exec}
                                    endOffset={exec.historyEndOffset}
                                    defer={deferOlderNodeAttempts && exec.outputBytes !== undefined && exec.id !== attempts.at(-1)?.id && exec.status !== "running" && !openedAttemptIds.has(exec.id)}
                                    foregroundReady={isConversationReady && foregroundExecutionReady}
                                    onUserResize={handleExpandableContentChange}
                                    onInitialOutputReady={handleExecutionOutputReady}
                                    onLoadingChange={handleExecutionLoadingChange}
                                    onCompactingChange={handleAttemptCompacting}
                                    inlineUserTurnTexts={inlineSteerTexts}
                                    inlineUserTurnRequestIds={inlineSteerRequestIds}
                                    liveSteers={executionLiveSteers}
                                    inlineSteerAttachments={inlineSteerAttachments}
                                    cardsCollapsed={effectiveCardsCollapsed}
                                    cardsTransition={cardsTransition}
                                    onEditUser={canEditInlineSteer && !exec.historyReadOnly ? handleEditInlineSteer : undefined}
                                    onInlineUserTurnsChange={handleInlineUserTurns}
                                  />
                                </div>
                              )}
                            </div>
                            {fallbackSteers.filter(item => item.position === "after").map(item => renderSteerBubble(item.steer))}
                          </React.Fragment>
                        );
                      })}
                      {turn.steerMessages
                        ?.filter(steer => !turn.executions.some(exec => exec.id === steer.executionId))
                        .map(renderSteerBubble)}
                      {isWaitingExecution && (
                        <div className={`serial-execution-panel${showExecutionRecords ? " execution-record-panel" : ""}`} aria-hidden="true">
                          {showExecutionRecords && attempts.at(-1) && (
                            <ExecutionRecordHeader execution={attempts.at(-1)!} expanded placeholder />
                          )}
                          <div style={{ display: "flex", flexDirection: "column" }}>
                            <ExecutionTranscriptPlaceholder />
                          </div>
                        </div>
                      )}
                    </React.Fragment>
                  );
                })}

                <WorkspaceDetailsPanel
                  key={`${currentRunKey}:${selectedNode.id}`}
                  open={detailsPanelOpen}
                  onToggle={toggleDetailsPanel}
                  showWorking={isSelectedNodeWorking}
                  compacting={isSelectedNodeCompacting}
                  workingLabel={nodeCompletionStatusText(activity, selectedNode.id) ?? publicationWorkingLabel}
                  summaryAction={footerSummaryActions}
                  scrollContainerRef={chatScrollRef}
                  onBeforeToggle={handleWorkspaceDetailsBeforeToggle}
                  onAfterToggle={handleWorkspaceDetailsAfterToggle}
                >
                  <p>Workspace: {execution?.worktree || config.repository || "preparing workspace…"}</p>
                  <p>Session id: {execution?.sessionId || "waiting for initialization…"}</p>
                  <p>
                    Commit:{" "}
                    {execution
                      ? `${shortCommit(execution.before, "not snapshotted")} → ${shortCommit(execution.after, execution.after === "" ? "direct modification (no snapshot)" : "pending")}`
                      : "pending"}
                  </p>
                  <div className="session-details-row">
                    <p>Start time: {formatSessionStartTime(executionSession.startedAt ?? execution?.startedAt)}</p>
                    <p>Time took: <ExecutionTimeTookText execution={execution} priorDurationSeconds={executionSession.priorDurationSeconds} /></p>
                  </div>
                  {(showExecutionTokenUsage || executionContext) && (
                    <SessionTokenUsage usage={executionUsage} context={executionContext}
                      showTokens={showExecutionTokenUsage} />
                  )}
                  {snapshotModelInfo && (
                    <div className="session-details-row">
                      <p>Model: {snapshotModelInfo.model}</p>
                      <p>Thinking level: {snapshotModelInfo.thinkingLevel}</p>
                    </div>
                  )}
                  {retryModelInfo && (
                    <div className="session-details-row">
                      <p>{t("重试时使用的模型：{0}", retryModelInfo.model)}</p>
                      <p>{t("重试时使用的思维等级：{0}", retryModelInfo.thinkingLevel)}</p>
                    </div>
                  )}
                </WorkspaceDetailsPanel>

                {selectedState?.error && (
                  <NodeErrorPanel error={selectedState.error} paused={selectedState.status === "paused"} />
                )}
              </div>
            </div>
            <button
              ref={scrollBottomBtnRef}
              type="button"
              className="scroll-to-bottom-btn"
              onClick={scrollToBottom}
            >
              <ArrowDown size={14} />
              <span>{t("最新")}</span>
            </button>
            <motion.div
              className="pane-bottom-chat"
              initial={false}
              animate={{ opacity: 1 }}
              transition={{ duration: 0.3, ease: [0.25, 0.1, 0.25, 1] }}
            >
              {followUpQueue && followUpQueue.length > 0 && (
                <div className="followup-queue-banner">
                  <div className="queue-info">
                    <Clock size={12} />
                    <span>{t("排队中 (")}{followUpQueue.length}): {followUpQueue[0].text.slice(0, 30)}...</span>
                  </div>
                  {onCancelFollowUp && (
                    <button
                      type="button"
                      className="queue-cancel-btn"
                      onClick={() => onCancelFollowUp(followUpQueue[0].id)}
                    >
                      {t("取消")}</button>
                  )}
                </div>
              )}
              <PromptBox
                key={composerKey}
                defaultValue={composerDrafts?.get(composerDraftKey) ?? ""}
                onChange={handleComposerChange}
                layoutId="conversation-composer"
                repository={config?.repository}
                runId={state.runId}
                node={conversationNode}
                isMerger={Boolean(selectedMerger)}
                draftStore={composerDrafts}
                draftKey={composerDraftKey}
                onSubmit={handleSendMessageWithScroll}
                placeholder={completedMergerReadOnly ? t("Merger 已完成") : isSelectedNodeWorking || selectedMergerRunning ? t("Steer...") : t("Type...")}
                isExecuting={isSelectedNodeWorking}
                isWorking={isSelectedNodeWorking}
                onInterrupt={onInterrupt ? () => { restoreUncommittedSteerDrafts(selectedNode?.id); onInterrupt(selectedNode?.id); } : undefined}
                onWithdraw={withdrawMessages}
                onContinue={continueSelectedAgent}
                disabled={nodeComposerDisabled}
              />
            </motion.div>
          </div>
        ) : (
          <div className="initial-query-view" data-transcript-budget-key={conversationViewKey}>
            <div
              className={`initial-query-scroll ${isConversationReady ? "conversation-ready" : "conversation-preparing"}`}
              data-transcript-preparing={(!isConversationReady || initialFillPending) && !isUserScrolledUpRef.current ? "true" : undefined}
              data-transcript-following={!isUnrunNode && !isUserScrolledUpRef.current ? "true" : undefined}
              ref={chatScrollRef}
              onScroll={handleChatScroll}
              style={conversationRevealStyle}
            >
              <div className="chat-messages-stream">
                {routeType === "serial" ? (
                  <div className="serial-turns-container" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                    {serialTurns.map((turn, index) => {
                      const isWaitingExecution =
                        turn.executions.length === 0 && !turn.userMessage.executionId && !turn.userMessage.delivery &&
                        index === serialTurns.length - 1 &&
                        (isSerialWorking || isMainViewWorking || pendingRequest);

                      return (
                        <React.Fragment key={turn.id}>
                          {turn.userMessage && (
                            <motion.div
                              className={`chat-message-row user${turn.isInitial ? "" : " planner-follow-up"}`}
                              initial={isConversationReady && isPlanning && turn.isInitial ? { opacity: 0 } : false}
                              animate={{ opacity: 1, y: 0, scale: 1 }}
                              transition={{ duration: 0.25, ease: [0.16, 1, 0.3, 1] }}
                            >
                              <EditableUserBubble
                                text={turn.userMessage.text.trim()}
                                images={turn.userMessage.images}
                                files={turn.userMessage.files}
                                editing={editingMessage?.id === turn.userMessage.id}
                                draft={editPrefillText ?? ""}
                                onDraftChange={onEditPrefillTextChange ?? (() => { })}
                                onEdit={onEditMessage && turn.userMessage.delivery !== "node_messaged" ? () => onEditMessage(turn.userMessage!) : undefined}
                                onCancel={() => onCancelEditMessage?.()}
                                onSend={(value) => onEditMessageSubmit ? onEditMessageSubmit(turn.userMessage!, value) : onSendMessage(value)}
                                disabled={locked && !isPlanning}
                                versions={turn.userMessage.versions}
                                currentVersionIndex={turn.userMessage.currentVersionIndex}
                                onSwitchVersion={(idx) => onSwitchMessageVersion?.(turn.userMessage!, idx)}
                              />
                            </motion.div>
                          )}
                          {turn.steerMessages
                            ?.filter(steer => !turn.executions.some(exec => exec.id === steer.executionId))
                            .map(renderSteerBubble)}

                          {turn.isInitial && showRouteBadge && (
                            <motion.div
                              className="route-decision-pill serial"
                              initial={isConversationReady && isPlanning ? { opacity: 0, scale: 0.96 } : false}
                              animate={{ opacity: 1, scale: 1 }}
                              transition={{ duration: isPlanning ? 0.25 : 0, ease: "easeOut" }}
                            >
                              <Compass size={13} />
                              <span>{t("任务路线决策：单节点执行")}</span>
                            </motion.div>
                          )}

                          {turn.executions.map((exec) => {
                            const ownedSteers = executionSteers(exec, turn.steerMessages ?? []);
                            const executionLiveSteers = liveSteers.filter(item => item.executionId === exec.id &&
                              ownedSteers.some(steer => inlineSteerKey(steer) === item.key));
                            const inlineSteerTexts = ownedSteers
                              .map(steer => nodeInstructionText(steer.text))
                              .filter(Boolean);
                            const inlineSteerRequestIds = ownedSteers
                              .map(steer => steer.steerRequestId)
                              .filter((id): id is string => !!id);
                            const inlineSteerAttachments: InlineSteerAttachment[] = ownedSteers
                              .filter(steer => steer.steerRequestId || steer.images?.length || steer.files?.length)
                              .map(steer => ({
                                requestId: steer.steerRequestId,
                                text: nodeInstructionText(steer.text),
                                inlineSteerOrdinal: steer.inlineSteerOrdinal ?? 0,
                                images: steer.images,
                                files: steer.files,
                              }))
                              .filter(steer => Boolean(steer.requestId || steer.text));
                            const fallbackSteers = fallbackSteersFor(exec, ownedSteers, executionLiveSteers, true);
                            return (
                              <React.Fragment key={exec.id}>
                                {/* Pending steers share the conversation column so they keep the
                                    same 40px/20px rhythm as follow-up turns, whether they are
                                    waiting above or below the transcript they steer. */}
                                {fallbackSteers.filter(item => item.position === "before").map(item => renderSteerBubble(item.steer))}
                                <div className="serial-execution-panel">
                                  <div className="serial-execution-body">
                                    <ExecutionTranscript
                                      key={exec.id}
                                      runId={state.runId}
                                      execution={exec}
                                      endOffset={exec.historyEndOffset}
                                      defer={deferOlderSerialExecutions && exec.outputBytes !== undefined && exec.id !== serialExecutions.at(-1)?.id && exec.status !== "running"}
                                      foregroundReady={isConversationReady && foregroundExecutionReady}
                                      onUserResize={handleExpandableContentChange}
                                      onInitialOutputReady={handleExecutionOutputReady}
                                      onLoadingChange={handleExecutionLoadingChange}
                                      onCompactingChange={handleAttemptCompacting}
                                      inlineUserTurnTexts={inlineSteerTexts}
                                      inlineUserTurnRequestIds={inlineSteerRequestIds}
                                      liveSteers={executionLiveSteers}
                                      inlineSteerAttachments={inlineSteerAttachments}
                                      cardsCollapsed={effectiveCardsCollapsed}
                                      cardsTransition={cardsTransition}
                                      onEditUser={canEditInlineSteer && !exec.historyReadOnly ? handleEditInlineSteer : undefined}
                                      onInlineUserTurnsChange={handleInlineUserTurns}
                                    />
                                  </div>
                                </div>
                                {fallbackSteers.filter(item => item.position === "after").map(item => renderSteerBubble(item.steer))}
                              </React.Fragment>
                            );
                          })}
                          {isWaitingExecution && (
                            <div className="serial-execution-panel" aria-hidden="true">
                              <div className="serial-execution-body">
                                <ExecutionTranscriptPlaceholder />
                              </div>
                            </div>
                          )}
                        </React.Fragment>
                      );
                    })}

                    <WorkspaceDetailsPanel
                      key={`${currentRunKey}:serial`}
                      open={detailsPanelOpen}
                      onToggle={toggleDetailsPanel}
                      label={t("会话信息")}
                      showWorking={isMainViewWorking}
                      compacting={isMainViewWorking && !!serialExecution?.id && !!compactingAttempts[serialExecution.id]}
                      workingLabel={nodeCompletionStatusText(activity, serialNode?.id) ?? publicationWorkingLabel}
                      summaryAction={footerSummaryActions}
                      scrollContainerRef={chatScrollRef}
                      onBeforeToggle={handleWorkspaceDetailsBeforeToggle}
                      onAfterToggle={handleWorkspaceDetailsAfterToggle}
                    >
                      <p>Session id: {serialExecution?.sessionId || "waiting for initialization…"}</p>
                      <div className="session-details-row">
                        <p>Start time: {formatSessionStartTime(serialSession.startedAt ?? serialExecution?.startedAt)}</p>
                        <p>Time took: <ExecutionTimeTookText execution={serialExecution} priorDurationSeconds={serialSession.priorDurationSeconds} /></p>
                      </div>
                      {(showSerialTokenUsage || serialContext) && (
                        <SessionTokenUsage usage={serialUsage} context={serialContext}
                          showTokens={showSerialTokenUsage} />
                      )}
                      {serialModelInfo && (
                        <div className="session-details-row">
                          <p>Model: {serialModelInfo.model}</p>
                          <p>Thinking level: {serialModelInfo.thinkingLevel}</p>
                        </div>
                      )}
                      {serialRetryModelInfo && (
                        <div className="session-details-row">
                          <p>{t("重试时使用的模型：{0}", serialRetryModelInfo.model)}</p>
                          <p>{t("重试时使用的思维等级：{0}", serialRetryModelInfo.thinkingLevel)}</p>
                        </div>
                      )}
                    </WorkspaceDetailsPanel>
                  </div>
                ) : (
                  <>
                    {plannerMessages.length > 0 && (
                      <div
                        key={plannerMessages[0].id}
                        className={`chat-message-row ${plannerMessages[0].role}`}
                      >
                        {plannerMessages[0].role === "user" ? (
                          <EditableUserBubble
                            text={plannerMessages[0].text.trim()}
                            images={plannerMessages[0].images}
                            files={plannerMessages[0].files}
                            editing={editingMessage?.id === plannerMessages[0].id}
                            draft={editPrefillText ?? ""}
                            onDraftChange={onEditPrefillTextChange ?? (() => { })}
                            onEdit={onEditMessage ? () => onEditMessage(plannerMessages[0]) : undefined}
                            onCancel={() => onCancelEditMessage?.()}
                            onSend={(value) => onEditMessageSubmit ? onEditMessageSubmit(plannerMessages[0], value) : onSendMessage(value)}
                            disabled={locked && !isPlanning}
                            versions={plannerMessages[0].versions}
                            currentVersionIndex={plannerMessages[0].currentVersionIndex}
                            onSwitchVersion={(idx) => onSwitchMessageVersion?.(plannerMessages[0], idx)}
                          />
                        ) : (
                          <div className={`chat-bubble-${plannerMessages[0].role} chat-message-${plannerMessages[0].role}`}>
                            <MarkdownRenderer content={plannerMessages[0].text} />
                          </div>
                        )}
                      </div>
                    )}

                    {/* 任务路线决策结果或评估中加载状态 */}
                    {(showRouteBadge && (isPlanning || effectiveRouteType !== "undecided")) && (
                      <motion.div
                        className={`route-decision-pill ${effectiveRouteType}`}
                        initial={isConversationReady && isPlanning ? { opacity: 0, scale: 0.96, y: 10 } : false}
                        animate={{ opacity: 1, scale: 1, y: 0 }}
                        transition={{ duration: isPlanning ? 0.42 : 0, ease: [0.16, 1, 0.3, 1] }}
                      >
                        {effectiveRouteType === "undecided" ? (
                          <>
                            <Loader2 size={13} className="spin" />
                            <span>{t("正在评估任务路线决策...")}</span>
                          </>
                        ) : (
                          <>
                            <Compass size={13} />
                            <span>{t("任务路线决策：多节点依赖拓扑图架构")}</span>
                          </>
                        )}
                      </motion.div>
                    )}

                    {/* 历史保存的规划活动记录（如重新加载或未被活动流完全覆盖时） */}
                    {savedPlannerIds.length > 0 && (
                      <div
                        data-transcript-staged={!useSavedPlanner ? "true" : undefined}
                        aria-hidden={!useSavedPlanner || undefined}
                        style={!useSavedPlanner ? { position: "absolute", left: 0, right: 0, top: 0, height: 0, overflow: "hidden", visibility: "hidden", pointerEvents: "none" } : undefined}
                      >
                        <PlanningActivity
                          runId={transcriptRunId}
                          planningIds={savedPlannerIds}
                          showUserTurns={savedPlannerShowsUserTurns}
                          skipFirstUser={plannerMessages.length > 0 && skipFirstPersistedTurn}
                          running={plannerActivityRunning}
                          livePlanningId={livePlanningId}
                          dividerSources={reviewPlannerIds}
                          sourceUserFallbacks={plannerSourceFallbacks}
                          rowHeights={plannerRowHeightsRef.current}
                          restoreAnchor={conversationScrollStateRef.current.get(conversationViewKey)?.anchor}
                          onRestoreScroll={updatePlannerRestoredScroll}
                          onCompactingChange={setPlannerHistoryCompacting}
                          onLoadingChange={setPlannerHistoryLoading}
                          onReady={() => {
                            setReadySavedPlannerKey(savedPlannerKey);
                            setReadySavedPlannerViewKey(savedPlannerViewKey);
                          }}
                          onOutputChange={(text) => setSavedPlannerRecord(previous =>
                            previous.key === savedPlannerKey && previous.text === text ? previous : { key: savedPlannerKey, text })}
                          onUserResize={handleExpandableContentChange}
                          cardsCollapsed={effectiveCardsCollapsed}
                          cardsTransition={cardsTransition}
                          edits={plannerEdits}
                          onEditUser={onEditMessageSubmit ? (text, replacement, _offset, images, piMessageTimestamp) =>
                            onEditMessageSubmit({
                              id: `planner-history-${piMessageTimestamp ?? text}`, role: "user", parentId: null,
                              text, images, piMessageTimestamp, runId: state.runId
                            }, replacement) : undefined}
                        />
                      </div>
                    )}

                    {/* 保留当前对话中的跟进消息；实时流已有同一消息时不重复渲染。 */}
                    {plannerMessages.slice(1).filter((msg) => {
                      if (msg.plannerSteerId) return false; // Rendered in the pending area or its exact Pi turn.
                      if (useSavedPlanner && savedPlannerShowsUserTurns && plannerMessageSources.has(msg.id)) return false;
                      if (msg.node && msg.node !== "planner") return false;
                      if (renderLivePlanner && plannerStream.items?.some((item: TranscriptItem) =>
                        item.role === "user" && item.id === msg.id)) return false;
                      // Keep an acknowledged steer visible across navigation
                      // until its turn actually appears in JSONL (start or end).
                      if (useSavedPlanner && savedPlannerShowsUserTurns) {
                        const text = msg.text.trim();
                        const count = remainingPersistedTurns.get(text) ?? 0;
                        if (count > 0) {
                          remainingPersistedTurns.set(text, count - 1);
                          return false;
                        }
                      }
                      return true;
                    }).map((msg) => (
                      <AnimatedUserTurn id={msg.id} animateAppear={msg.animateAppear}
                        className="chat-message-row user planner-follow-up" key={msg.id}>
                        <EditableUserBubble
                          text={msg.text.trim()}
                          images={msg.images}
                          files={msg.files}
                          editing={editingMessage?.id === msg.id}
                          draft={editPrefillText ?? ""}
                          onDraftChange={onEditPrefillTextChange ?? (() => { })}
                          onEdit={onEditMessage ? () => onEditMessage(msg) : undefined}
                          onCancel={() => onCancelEditMessage?.()}
                          onSend={(value) => onEditMessageSubmit ? onEditMessageSubmit(msg, value) : onSendMessage(value)}
                          disabled={locked && !isPlanning}
                          versions={msg.versions}
                          currentVersionIndex={msg.currentVersionIndex}
                          onSwitchVersion={(idx) => onSwitchMessageVersion?.(msg, idx)}
                        />
                      </AnimatedUserTurn>
                    ))}

                    {/* Planner 顺序流式记录：严格按实际发生时序呈现用户追加消息、工具调用、思维链与输出文字 */}
                    {renderLivePlanner && livePlannerItems.length > 0 ? (
                      <PlannerTranscript items={displayedLivePlannerItems} isPlanning={isPlanning} locked={locked}
                        cardsCollapsed={effectiveCardsCollapsed}
                        cardsTransition={cardsTransition}
                        editingMessage={editingMessage} draft={editPrefillText ?? ""}
                        onDraftChange={onEditPrefillTextChange ?? (() => { })} onEditMessage={onEditMessage}
                        onCancelEdit={onCancelEditMessage} onEditSubmit={onEditMessageSubmit}
                        onSendMessage={onSendMessage} onUserResize={handleExpandableContentChange} />
                    ) : (
                      renderLivePlanner && (plannerStream.plannerThinking || plannerStream.plannerText) && (
                        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                          {plannerStream.plannerThinking && (
                            effectiveCardsCollapsed ? (
                              <ActivitySummaryRow
                                item={{
                                  id: "summary_live_planner_thinking",
                                  type: "activity_summary",
                                  role: "assistant",
                                  status: isPlanning && plannerStream.plannerThinkingActive ? "running" : "success",
                                  summaryOpen: isPlanning,
                                  summaryItems: [{
                                    id: "live_planner_thinking",
                                    type: "thinking",
                                    role: "assistant",
                                    content: plannerStream.plannerThinking,
                                    status: isPlanning && plannerStream.plannerThinkingActive ? "running" : "success",
                                  }],
                                }}
                                transitionPhase={cardsTransition}
                                defaultThinkingExpanded={true}
                                onExpandedChange={handleExpandableContentChange}
                                onChildResize={handleExpandableContentChange}
                              />
                            ) : (
                              <ThinkingCard
                                item={{
                                  id: "live_planner_thinking",
                                  type: "thinking",
                                  role: "assistant",
                                  content: plannerStream.plannerThinking,
                                  status: isPlanning && plannerStream.plannerThinkingActive ? "running" : "success",
                                }}
                                isStreaming={isPlanning && plannerStream.plannerThinkingActive}
                                title="Chain of Thought"
                                defaultExpanded={true}
                                autoExpandWhileStreaming={true}
                                animateAppear={false}
                                onExpandedChange={handleExpandableContentChange}
                              />
                            )
                          )}
                          {plannerStream.plannerText && (
                            <div className="chat-message-row assistant">
                              <div className="chat-bubble-assistant chat-message-assistant">
                                <StreamingAssistantBubble content={plannerStream.plannerText} isStreaming={isPlanning} />
                              </div>
                            </div>
                          )}
                        </div>
                      )
                    )}
                    {pendingPlannerSteers.length > 0 && <div className="planner-steer-list" aria-label={t("Planner 待处理消息")} aria-live="polite">
                      {pendingPlannerSteers.map(row => {
                        return <div className={`planner-steer-entry ${row.status}`} key={row.id}>
                            <div className="chat-message-row user planner-steer-message">
                              <EditableUserBubble text={row.message.text.trim()} images={row.message.images} files={row.message.files}
                                editing={false} draft="" onDraftChange={() => {}} onCancel={() => {}} onSend={() => false} />
                            </div>
                          <div className="planner-steer-state"><span>{plannerSteerLabel(row)}</span>
                            {["submitted", "queued", "accepted"].includes(row.status) && <> · {steerShortcutHint()}</>}
                          </div>
                        </div>;
                      })}
                    </div>}
                  </>
                )}
                {showPlannerDetails && (
                  <WorkspaceDetailsPanel
                    key={`${currentRunKey}:planner`}
                    open={detailsPanelOpen}
                    onToggle={toggleDetailsPanel}
                    label={t("规划会话信息")}
                    showWorking={isMainViewWorking}
                    compacting={isMainViewCompacting}
                    workingLabel={publicationWorkingLabel}
                    summaryAction={footerSummaryActions}
                    scrollContainerRef={chatScrollRef}
                    onBeforeToggle={handleWorkspaceDetailsBeforeToggle}
                    onAfterToggle={handleWorkspaceDetailsAfterToggle}
                  >
                    <PlannerSessionDetails state={state} failedPlanning={failedPlanning} config={config}
                      envOverrides={envOverrides} isPlanning={isPlanning} startedAt={plannerStream?.startedAt}
                      plannerTurnHistory={plannerTurnHistory} />
                  </WorkspaceDetailsPanel>
                )}
              </div>

              {/* 规划失败提示 */}
              {failedPlanning && !isPlanning && (failedPlanning.error || failedPlanning.status === "failed") && (
                <div ref={failureNoticeRef} className="planning-error-notice">
                  <AlertCircle size={14} />
                  <span>{t("规划未通过：")}{localizeError(failedPlanning.error || t("规划阶段异常中断"))}</span>
                </div>
              )}

              {showExecutionOverview && routeType === "graph" && (state.graph.nodes.length > 0 || hasCompletedPublication) && (
                <div className={`planner-result-cards${hidePlannerResultCards ? " is-hidden" : ""}`}
                  aria-hidden={hidePlannerResultCards || undefined}
                  inert={hidePlannerResultCards ? true : undefined}>
                  <div className="planner-result-cards-inner">
                    <ExecutionOverview state={state} completed={completed} publicationWorking={publicationWorking}
                      hasCompletedPublication={hasCompletedPublication} repository={config?.repository || repoInfo?.path}
                      onSelectNode={id => { setSelected(id); setSelectedMergerId(""); }} />
                  </div>
                </div>
              )}
            </div>
            <button
              ref={scrollBottomBtnRef}
              type="button"
              className="scroll-to-bottom-btn"
              onClick={scrollToBottom}
            >
              <ArrowDown size={14} />
              <span>{t("最新")}</span>
            </button>
            <motion.div
              className="pane-bottom-chat"
              initial={false}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.48, ease: [0.16, 1, 0.3, 1] }}
            >
              {followUpQueue && followUpQueue.length > 0 && (
                <div className="followup-queue-banner">
                  <div className="queue-info">
                    <Clock size={12} />
                    <span>{t("排队中 (")}{followUpQueue.length}): {followUpQueue[0].text.slice(0, 30)}...</span>
                  </div>
                  {onCancelFollowUp && (
                    <button
                      type="button"
                      className="queue-cancel-btn"
                      onClick={() => onCancelFollowUp(followUpQueue[0].id)}
                    >
                      {t("取消")}</button>
                  )}
                </div>
              )}
              <PromptBox
                key={composerKey}
                defaultValue={composerDrafts?.get(composerDraftKey) ?? ""}
                onChange={handleComposerChange}
                layoutId="conversation-composer"
                repository={config?.repository}
                runId={state.runId}
                node={isSerialExecution ? state.graph.nodes[0]?.id : undefined}
                conversationModel
                planMode={effectiveRouteType === "serial" ? "serial" : effectiveRouteType === "graph" ? "graph" : undefined}
                draftStore={composerDrafts}
                draftKey={composerDraftKey}
                onSubmit={handleSendMessageWithScroll}
                placeholder={isMainViewWorking ? t("Steer...") : t("Type...")}
                isExecuting={isMainViewWorking}
                isWorking={isMainViewWorking}
                onInterrupt={onInterrupt ? () => { restoreUncommittedSteerDrafts(); onInterrupt(); } : undefined}
                onWithdraw={withdrawMessages}
                onContinue={isSerialExecution && serialNode && canContinueNode(serialNodeState) ? () => continueNode(serialNode.id)
                  : routeType === "graph" && canRetryPublication ? retryPublication
                    : routeType === "graph" && !isMainViewWorking && (failedPlanning ?? state.planning)?.status === "failed" &&
                    (failedPlanning ?? state.planning)?.planType === "graph" && (failedPlanning ?? state.planning)?.runId === state.runId
                    ? onContinuePlanner : undefined}
                disabled={mainComposerDisabled}
              />
            </motion.div>
          </div>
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
          <ChevronLeft size={18} strokeWidth={1.6} aria-hidden="true" />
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
              || (!state.approved && !["awaiting_approval", "rejected"].includes(state.phase))}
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
      {/* A newly opened Conversation paints both panes immediately. Only later
          graph expansion/collapse animates the pane; history fades separately. */}
      <AnimatePresence mode="wait" initial={false} onExitComplete={() => {
        setRightPaneClosingRunKey(null);
        setGraphPane(current => current.collapsed ? { ...current, generation: current.generation + 1 } : current);
      }}>
        {showRightPane && (
          <GraphPanePresence key={graphViewportKey}>
            <motion.div
              className={`workbench-resizer ${isResizing ? "active" : ""}`}
              initial={reduceMotion ? false : { opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: reduceMotion ? 0 : 0.45, ease: [0.22, 1, 0.36, 1] }}
              ref={setGraphResizerRef}
              role="separator"
              tabIndex={0}
              aria-orientation="vertical"
              aria-label={showingChangesPane && !hasGraphPane ? t("调整文件变更面板宽度") : t("调整执行拓扑图宽度")}
              aria-description={t("左右拖动调整宽度，继续向右拖动可收起；双击恢复默认，Enter 收起")}
              aria-valuenow={Math.round((1 - splitRatio) * 100)}
              onPointerDown={handleStartResize}
              onKeyDown={handleResizeKeyDown}
              onDoubleClick={handleResetResizer}
            >
              <div className="resizer-handle" />
            </motion.div>

            <div className="graph-pane-aperture">
            <motion.div
              ref={graphPaneRef}
              className="graph-pane"
              initial={reduceMotion ? false : { opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: reduceMotion ? 0 : 0.45, ease: [0.22, 1, 0.36, 1] }}
            >
              {hasGraphPane ? (
                <>
                  <div
                    className={`graph-view-layer ${showingChangesPane && (reduceMotion || changesOverlaySettled) ? "is-obscured" : ""}`}
                    inert={showingChangesPane || undefined}
                    aria-hidden={showingChangesPane || undefined}
                  >
                    <div className="graph-toolbar">
                      <div className="toolbar-left">
                        <strong>{t("执行拓扑图")}</strong>
                      </div>
                      <div className="toolbar-right">
                        <button
                          type="button"
                          className="icon-button"
                          aria-label={t("编辑 Graph IR")}
                          title={t("编辑 Graph IR")}
                          onClick={onOpenEditor}
                        >
                          <Code2 size={16} />
                        </button>
                      </div>
                    </div>

                    <div className="graph-canvas" ref={graphCanvasRef}>
                      <GraphCanvas runKey={graphViewportKey} ready={isGraphReadyForRun}
                        nodes={animatedNodes} edges={edges} nodeTypes={nodeTypes} edgeTypes={edgeTypes} tokens={tokens}
                        onInit={centerGraph} onSelect={selectGraphNode} onLayout={synchronizeGraph} onFitStart={manualGraphFit} onPaneContextMenu={openGraphMenu} />

                      {state.graph.nodes.length > 0 && graphFeedbackEnabled(state, config.feedbackEnabled ?? false) && (
                        <motion.div
                          className="graph-note"
                          initial={reduceMotion ? false : { opacity: 0, y: 4 }}
                          animate={{ opacity: 1, y: 0 }}
                          transition={{ duration: reduceMotion ? 0 : 0.3, ease: [0.22, 1, 0.36, 1] }}
                        >
                          <span className="note-line" />{t("依赖前进")}<span className="note-line feedback" />{t("执行反馈")}</motion.div>
                      )}
                    </div>

                    {state.graph.nodes.length > 0 && (
                      // Fade the footer itself in when the first node opens the pane.
                      // Opacity only: a transform here would move the pinned geometry
                      // the resize and short-window tests measure against the workbench.
                      <motion.div
                        className="graph-bottom"
                        initial={reduceMotion ? false : { opacity: 0 }}
                        animate={{ opacity: 1 }}
                        transition={{ duration: reduceMotion ? 0 : 0.3, ease: [0.22, 1, 0.36, 1] }}
                      >
                        <div className="progress-label">
                          <FooterProgressLabel token={String(completed)} disabled={reduceMotion}>
                            {completed} / {state.graph.nodes.length}{t(" 节点完成")}
                          </FooterProgressLabel>
                        </div>
                        <div className="progress-track" role="progressbar"
                          aria-label={t("节点完成进度")}
                          aria-valuemin={0} aria-valuemax={state.graph.nodes.length} aria-valuenow={completed}>
                          <motion.div
                            initial={false}
                            animate={{ width: `${(completed / Math.max(1, state.graph.nodes.length)) * 100}%` }}
                            transition={{ duration: reduceMotion ? 0 : 0.5, ease: [0.22, 1, 0.36, 1] }}
                          />
                        </div>

                        <div className="approval-row">
                          <FooterStatusLabel
                            token={footerStatusKey}
                            disabled={reduceMotion}
                            title={publicationTarget ? `${t("目标目录：")}${publicationTarget}` : undefined}
                          >
                            {activityStatus ? (
                              <><span className="progress-dot" />{activityStatus}</>
                            ) : publicationFailedNow ? (
                              <><AlertCircle size={12} aria-hidden="true" />{t("回写失败，需要处理")}</>
                            ) : publicationWorking ? (
                              <><Loader2 size={12} className="spin" aria-hidden="true" />{publicationMerging ? t("merger 正在修复冲突") : t("正在写回工作文件夹")}</>
                            ) : graphPhase === "planning" ? t("规划中")
                              : graphPhase === "running" ? t("确定性运行时正在推进")
                                : graphPhase === "followup" ? t("源目录直改中（无快照）")
                                  : graphPhase === "needs_attention" ? t("执行已停止，请检查失败或阻塞节点")
                                    : graphPhase === "pausing" ? t("正在停止运行中的节点…")
                                      : graphPhase === "paused" ? (resumingPausedWork
                                        ? (hasOtherFailures ? t("继续将先恢复暂停的任务；其他失败节点可稍后重试。") : t("执行已暂停，点击继续可恢复"))
                                        : t("执行已停止，点击继续恢复失败节点（不会追加消息）"))
                                        : graphPhase === "completed" ? t("运行已完成 - 本次消耗 Token:{0} Cached:{1}",
                                          // Task tokens exclude cache reads but include
                                          // one-time cache writes; reasoning is inside
                                          // output. The percentage is the prompt cache-hit rate.
                                          formatTokenCount(consumedTokenCount(state.runMetrics?.totalUsage)),
                                          formatCacheHitRate(state.runMetrics?.totalUsage))
                                          : phaseText[graphPhase] ?? (state.approved ? graphPhase : "")}
                          </FooterStatusLabel>
                          <FooterControlsGroup token={footerControlKey} disabled={reduceMotion}>
                            {publicationFailedNow ? (
                              <button key="retry-publication-btn" type="button" className="primary" disabled={locked || controlPending !== null} onClick={retryPublication}>
                                {t("重试回写")}
                              </button>
                            ) : graphPhase === "awaiting_approval" ? (
                              <>
                                <button key="reject-btn" type="button" className="text-button" disabled={locked} onClick={() => onControl("reject")}>
                                  {t("拒绝")}
                                </button>
                                <button key="approve-btn" type="button" className="primary" disabled={locked} onClick={onOpenApproval}>
                                  <Play size={13} fill="currentColor" aria-hidden="true" />{t("批准")}
                                </button>
                              </>
                            ) : state.approved && !publicationWorking ? (
                              <button
                                key="execution-control-btn"
                                type="button"
                                className="primary graph-execution-control"
                                // A settled run with nothing running or paused has no
                                // pause/resume semantics: pausing is a no-op and the
                                // following 继续 would just un-pause it without
                                // continuing any node. The backend recovery hint
                                // identifies failed attempts that Continue can retry.
                                // Planner turns use their composer's Stop, not this control.
                                disabled={isPlanning || locked || controlPending !== null || publishing || publicationFailed || (state.phase === "completed" && !canContinue) || graphPhase === "pausing"
                                  || (graphPhase === "needs_attention" && !canContinue)}
                                title={graphPhase === "needs_attention" && !canContinue ? t("执行已停止；请在失败节点的对话中发送介入指令以继续") : undefined}
                                onClick={() => {
                                  const action = canContinue ? "resume" : "pause";
                                  if (action === "pause") restoreUncommittedSteerDrafts();
                                  setControlPending(action);
                                  onControl(action);
                                }}
                              >
                                {controlPending ? <Loader2 size={13} className="spin" /> : canContinue ? <Play size={13} /> : <Pause size={13} />}
                                {controlPending === "pause" || graphPhase === "pausing" ? t("正在暂停")
                                  : controlPending === "resume" ? t("正在继续")
                                    : canContinue ? t("继续") : t("暂停")}
                              </button>
                            ) : null}
                          </FooterControlsGroup>
                        </div>
                        {publicationErrorText && (
                          <motion.p
                            className="publication-failure"
                            role="alert"
                            initial={reduceMotion ? false : { opacity: 0, y: -4 }}
                            animate={{ opacity: 1, y: 0 }}
                            transition={footerMotion}
                          >{localizeError(publicationErrorText)}</motion.p>
                        )}
                      </motion.div>
                    )}
                  </div>
                  <AnimatePresence initial={false}>
                    {showingChangesPane && (
                      <ChangesOverlayPresence
                        key="changes-overlay"
                        reduceMotion={reduceMotion}
                        onEntered={handleChangesOverlayEntered}
                      >
                        <WorkspaceChangesPane
                          id={changesPanelId}
                          runId={state.runId}
                          viewScopeKey={changesViewScopeKey}
                          scopedExecutionIds={scopedChangeExecutionIds}
                          summary={workspaceChangesSummary}
                          isLoaded={workspaceChangesLoaded}
                          refreshVersion={workspaceChangesRefreshVersion}
                          loadingMore={workspaceChangesLoadingMore}
                          remoteExhausted={workspaceChangesRemoteExhausted}
                          onLoadMore={loadMoreWorkspaceChanges}
                          hasGraphPane={hasGraphPane}
                          onSelectGraph={closeChangesPane}
                          onClose={closeChangesPane}
                          onOpenFile={handleOpenChangedFile}
                        />
                      </ChangesOverlayPresence>
                    )}
                  </AnimatePresence>
                </>
              ) : (
                <WorkspaceChangesPane
                  id={changesPanelId}
                  runId={state.runId}
                  viewScopeKey={changesViewScopeKey}
                  scopedExecutionIds={scopedChangeExecutionIds}
                  summary={workspaceChangesSummary}
                  isLoaded={workspaceChangesLoaded}
                  refreshVersion={workspaceChangesRefreshVersion}
                  loadingMore={workspaceChangesLoadingMore}
                  remoteExhausted={workspaceChangesRemoteExhausted}
                  onLoadMore={loadMoreWorkspaceChanges}
                  hasGraphPane={false}
                  onSelectGraph={closeChangesPane}
                  onClose={closeChangesPane}
                  onOpenFile={handleOpenChangedFile}
                />
              )}
            </motion.div>
            </div>
          </GraphPanePresence>
        )}
      </AnimatePresence>
    </section>
    </WorkspaceImageProvider>
  );
});

GraphWorkbench.displayName = "GraphWorkbench";

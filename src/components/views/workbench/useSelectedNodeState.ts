import { useEffect, useMemo, useState } from "react";
import { t } from "../../../i18n";
import type { ChatMessage, Config, Execution, Snapshot } from "../../../types";
import { graphCardIds, selectedMergerNode } from "../../../lib/graphNodeIdentity";
import { isNodeWorking, nodeDependenciesCompleted } from "../../../lib/nodeWorking";
import { steerRollbackKey, numberSteers } from "../../../lib/pendingSteers";
import { getMergerSystemPrompt } from "../../../services/mergerPrompt";
import { runtimeService } from "../../../services/runtime";
import {
  activeLocalNodeMessages,
  activeNodeConversationEvents,
  buildConversationTurns,
  claimRecordedTurns,
  executionIdForMessage,
  nodeConversationExecutions,
  versionIndexForEdit,
  versionsForEdit,
  type ConversationExecution,
} from "../../../services/conversationBranch";
import { executionSessionTiming, executionSessionUsageThrough } from "../../../services/sessionMetrics";
import { attemptSessionContext, sessionContext, sessionTokenUsage } from "../../../utils/tokenUsage";
import { resolveExecutionModelAndThinking, resolveRetryModelAndThinking } from "../../../modelConfig";

export type NodeTurn = {
  id: string;
  isInitial: boolean;
  userMessage?: ChatMessage;
  /** Steers delivered while this turn's execution was live. They belong
   * above that execution's transcript, not in a turn of their own. */
  steerMessages?: ChatMessage[];
  executions: ConversationExecution[];
};

interface UseSelectedNodeStateParams {
  state: Snapshot;
  config: Config;
  envOverrides: Record<string, string>;
  selected: string;
  selectedMergerId: string;
  attemptId: string;
  effectiveMessages: readonly ChatMessage[];
  rolledBackSteerKeys: ReadonlySet<string>;
  pendingRequest: boolean;
  compactingAttempts: Record<string, boolean>;
}

export function useSelectedNodeState({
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
}: UseSelectedNodeStateParams) {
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
  const completedMergerReadOnly = selectedMerger?.status === "completed";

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
  const selectedMergerContinuable = !!selectedMerger && selectedMerger.status === "failed";

  const nodeMessages = useMemo(() => {
    if (!selectedNode) return [];
    const mergerConversationActive = !!selectedMerger;
    const conversationExecutions = mergerConversationActive ? state.mergers ?? [] : state.executions;
    const conversationExecutionIds = new Set(conversationExecutions
      .filter(execution => execution.node === conversationNode).map(execution => execution.id));
    const localMessages = effectiveMessages.filter((msg) => msg.role === "user" && msg.node === conversationNode &&
      msg.runId === state.runId &&
      (mergerConversationActive ? msg.conversationKind === "merger" : msg.conversationKind !== "merger"));
    const local = mergerConversationActive
      ? localMessages
      : activeLocalNodeMessages(localMessages, state, conversationNode, false);
    const localRemaining = [...local];
    const activeEvents = (mergerConversationActive ? state.events : activeNodeConversationEvents(state, conversationNode)).filter((event) => {
      if (mergerConversationActive) {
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
    latestNodeTurn.userMessage?.delivery !== "steered" && !latestNodeTurn.userMessage?.executionId &&
    (isSelectedNodeWorking || (pendingRequest && !latestNodeTurn.userMessage?.delivery));

  return {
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
    nodeMessages,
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
  };
}

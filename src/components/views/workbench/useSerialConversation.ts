import { useMemo } from "react";
import type { Snapshot, PlanRouteType, Config, Execution, ChatMessage } from "../../../types";
import {
  activeLocalNodeMessages, activeNodeConversationEvents, buildConversationTurns, claimRecordedTurns,
  nodeConversationExecutions, executionIdForMessage, versionIndexForEdit, versionsForEdit,
  type ConversationExecution,
} from "../../../services/conversationBranch";
import { numberSteers, steerRollbackKey } from "../../../lib/pendingSteers";
import { attemptSessionContext, sessionContext, sessionTokenUsage } from "../../../utils/tokenUsage";
import { shouldDeferOlderExecutions } from "../../../services/transcriptPaging";
import { executionSessionTiming, executionSessionUsageThrough } from "../../../services/sessionMetrics";
import { resolveExecutionModelAndThinking, resolveRetryModelAndThinking } from "../../../modelConfig";

interface SerialConversationOptions {
  routeType: PlanRouteType;
  state: Snapshot;
  cardsCollapsed: boolean;
  allExecutions: Execution[];
  config: Config;
  envOverrides?: Record<string, string>;
  effectiveMessages: readonly ChatMessage[];
  rolledBackSteerKeys: ReadonlySet<string>;
}

export function useSerialConversation({
  routeType, state, cardsCollapsed, allExecutions, config, envOverrides, effectiveMessages, rolledBackSteerKeys,
}: SerialConversationOptions) {
  const serialNode = routeType === "serial" && state.graph.nodes.length > 0 ? state.graph.nodes[0] : undefined;
  const serialNodeState = serialNode ? state.nodes[serialNode.id] : undefined;
  const serialExecutions = useMemo(() => {
    if (!serialNode) return [];
    return nodeConversationExecutions(state, serialNode.id)
      .sort((a, b) => a.startedAt - b.startedAt);
  }, [serialNode?.id, state.executions, state.supersededExecutionIds]);
  const serialExecution: Execution | undefined = serialExecutions[serialExecutions.length - 1];
  const deferOlderSerialExecutions = useMemo(() => shouldDeferOlderExecutions(serialExecutions, cardsCollapsed), [serialExecutions, cardsCollapsed]);
  const serialSession = useMemo(() => executionSessionTiming(allExecutions, serialExecution), [allExecutions, serialExecution]);
  const serialUsageThrough = useMemo(() => executionSessionUsageThrough(allExecutions, serialExecution),
    [allExecutions, serialExecution]);
  const serialUsage = serialUsageThrough.latest
    ? (sessionTokenUsage(state.runMetrics?.sessionUsage, serialExecution?.sessionId)
      ?? (serialUsageThrough.complete ? serialUsageThrough.usage : undefined))
    : serialUsageThrough.usage;
  const serialContext = serialUsageThrough.latest
    ? (sessionContext(state.runMetrics?.sessionContext, serialExecution?.sessionId)
      ?? attemptSessionContext(serialExecution?.metrics))
    : attemptSessionContext(serialExecution?.metrics);
  const showSerialTokenUsage = !serialExecution || serialUsageThrough.latest || serialUsageThrough.complete;
  const serialModelInfo = useMemo(() => {
    if (!serialExecution) return null;
    return resolveExecutionModelAndThinking(
      serialExecution,
      false,
      state.config || config,
      envOverrides,
      serialNodeState?.modelConfig
    );
  }, [serialExecution, serialNodeState?.modelConfig, state.config, config, envOverrides]);
  const serialRetryModelInfo = resolveRetryModelAndThinking(
    serialExecution, serialExecutions.at(-1)?.id, serialNodeState, state.config || config, envOverrides
  );

  const serialTurns = useMemo(() => {
    if (routeType !== "serial") return [];
    type SerialTurn = {
      id: string;
      userMessage: ChatMessage;
      isInitial: boolean;
      /** Steers delivered while this turn's execution was live. Keep them above
       * the transcript they steered instead of creating a later empty turn. */
      steerMessages?: ChatMessage[];
      executions: ConversationExecution[];
    };

    const routedSerialImages = state.events.find(
      (event) => event.type === "routed" && event.plan_type === "serial" && event.images?.length
    )?.images;
    let messages: ChatMessage[] = effectiveMessages.length > 0 ? [...effectiveMessages] : (
      state.graph.originalGoal ? [{
        id: "msg-initial-goal",
        parentId: null,
        role: "user" as const,
        text: state.graph.originalGoal,
        images: routedSerialImages,
      }] : []
    );
    // Serial is selected before the backend creates its node. Render the
    // optimistic messages and their waiting space now, not after that snapshot.
    if (!serialNode) {
      return messages.map((userMessage, index) => ({
        id: userMessage.id, userMessage, isInitial: index === 0, executions: [] as ConversationExecution[], steerMessages: [] as ChatMessage[],
      }));
    }
    messages = activeLocalNodeMessages(messages, state, serialNode.id, true);
    const hasFirstTurnEdit = state.events.some((event) =>
      event.type === "conversation_edited" && event.target === serialNode.id && event.first_turn);
    if (hasFirstTurnEdit && messages[0] && !messages[0].node && messages[0].text !== serialNode.task) {
      messages = [{ ...messages[0], text: serialNode.task }, ...messages.slice(1)];
    }
    const localRemaining = messages.filter((msg) => msg.node === serialNode.id);
    const activeEvents = activeNodeConversationEvents(state, serialNode.id).filter((event) =>
      ((event.type === "node_messaged" || event.type === "steered") && event.node === serialNode.id) ||
      ((event.type === "invalidated" && event.human || (event.type === "conversation_edited" && !event.first_turn)) && event.target === serialNode.id && !!event.instruction)
    );
    const matchedLocals = claimRecordedTurns(localRemaining, activeEvents);
    const recorded = activeEvents.map((event): ChatMessage => ({
      id: matchedLocals.get(event.sequence)?.id ?? `event-${event.sequence}`, parentId: null, role: "user",
      text: event.instruction || "", images: event.images, files: matchedLocals.get(event.sequence)?.files, node: serialNode.id, runId: state.runId,
      versions: event.type === "conversation_edited" ? versionsForEdit(state, event) : undefined,
      currentVersionIndex: event.type === "conversation_edited" ? versionIndexForEdit(state, event) : undefined,
      executionId: executionIdForMessage(state, event), steerRequestId: event.request_id,
      pendingExecution: state.nodes[serialNode.id]?.pendingMessages?.some(message => message.sequence === event.sequence),
      delivery: event.type === "node_messaged" || event.type === "steered" ? event.type : undefined,
    }));
    if (matchedLocals.size > 0) {
      const replacedIds = new Set(Array.from(matchedLocals.values(), message => message.id));
      messages = messages.filter(message => !replacedIds.has(message.id));
    }
    // A fresh browser session may have only a recorded follow-up, not the
    // original prompt in local state. Keep the initial task paired with its execution.
    if ((messages.length === 0 || messages[0]?.node === serialNode.id) && state.graph.originalGoal) {
      messages.unshift({ id: "msg-initial-goal", role: "user", text: state.graph.originalGoal, images: routedSerialImages });
    }
    if (messages.length === 0) return [];
    const initialEdit = [...state.events].reverse().find((event) =>
      event.type === "conversation_edited" && event.target === serialNode.id && event.first_turn);
    if (initialEdit && !messages[0].versions) {
      const versions = versionsForEdit(state, initialEdit);
      messages[0] = {
        ...messages[0],
        images: messages[0].images ?? initialEdit.images ?? routedSerialImages,
        versions,
        currentVersionIndex: versionIndexForEdit(state, initialEdit, versions),
      };
    } else if (!initialEdit && !messages[0].images?.length && routedSerialImages?.length) {
      messages[0] = { ...messages[0], images: routedSerialImages };
    }
    messages.splice(1, 0, ...recorded);

    const followUps = numberSteers(messages.slice(1)).filter(message => {
      const key = steerRollbackKey(message);
      return !key || !rolledBackSteerKeys.has(key);
    });
    return buildConversationTurns<SerialTurn>({
      initialTurn: {
        id: messages[0].id,
        userMessage: messages[0],
        isInitial: true,
        executions: serialExecutions[0] && !messages.slice(1).some(message => message.delivery !== "steered" && message.executionId === serialExecutions[0].id)
          ? [serialExecutions[0]] : [],
      },
      messages: followUps,
      executions: serialExecutions,
      createFollowUpTurn: (msg, execs) => ({
        id: msg.id,
        userMessage: { ...msg, executionId: execs[0]?.id ?? msg.executionId },
        isInitial: false,
        executions: execs,
      }),
    });
  }, [routeType, serialNode?.id, effectiveMessages, serialExecutions, state.graph.originalGoal, state.runId, state.events, rolledBackSteerKeys]);

  return {
    serialNode, serialNodeState, serialExecutions, serialExecution, serialTurns, deferOlderSerialExecutions,
    serialSession, serialUsage, serialContext, showSerialTokenUsage, serialModelInfo, serialRetryModelInfo,
  };
}

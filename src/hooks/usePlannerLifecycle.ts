import { t } from "../i18n";
import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import type {
  ChatMessage, Config, FileAttachment, ImageAttachment, PlanMode, PlanRouteType, PlanningSummary,
  Snapshot,
} from "../types";
import { emptySnapshot } from "../types";
import type { PlannerStreamState } from "../services/plannerStream";
import {
  appendPlannerError,
  settlePlannerTurn,
  stopPlannerStream,
  applyPlannerAssistantMessageEnd,
  applyPlannerExtensionError,
  applyPlannerGraphEditsToState,
  applyPlannerTextDelta,
  applyPlannerThinkingUpdate,
  applyPlannerToolCallUpdate,
  applyPlannerToolExecutionEnd,
  applyPlannerToolExecutionStart,
  applyPlannerUserMessageStart,
  applyPlannerCompaction,
  applyPlannerEntryAppended,
} from "../services/plannerStream";
import { closeThinkingItems, splitThinkingTagDelta } from "../services/thinkingTranscript";
import { plannerContentSteerId } from "../services/plannerText";
import { PlannerGraphEditQueue, plannerEdgeEdits, plannerNodeEdits } from "../lib/plannerGraphEdits";
import { graphEdgeId } from "../hooks/useGraphElements";
import { planningModelRoles, modelRoles, providerIdForModel, roleModelConfig } from "../modelConfig";
import { deduceRouteType } from "../services/executionRoute";
import { providerAuth } from "../services/providerAuth";
import { runtimeService } from "../services/runtime";
import { requestBrowserNotificationPermission } from "../services/completionNotifications";
import { landingDraftKey, clearLandingDraft, saveLandingDraft } from "../services/landingDraft";
import { stripManagedAttachmentMentions, truncateRunLabel } from "../utils/attachmentPath";
import { resetPresentedCardIds } from "../services/cardAnimations";
import { unregisterImageBlobUrl } from "../services/originalImagePreview";
import { ComposerDrafts, type ComposerDraftAttachment } from "../services/composerDrafts";
import type { RunSnapshotStore } from "../services/runSnapshotStore";
import { snapshotBelongsToWorkspace } from "../services/workspaceConversations";
import { STORAGE_KEYS, writeStorageJson } from "../services/appStorage";
import { createPlanningRecovery, isPlannerStop } from "../services/planningRecovery";

// This hook owns the browser-side Planner turn. The backend stream remains the
// authority for durable state. Local graph edits and transcript rows are only
// a foreground preview until the terminal snapshot is committed.

type PlanningRecovery = ReturnType<typeof createPlanningRecovery>;
type SetState<T> = Dispatch<SetStateAction<T>>;
type PlannerStartOptions = {
  requestId?: string;
  extensionDraftId?: string;
  displayText?: string;
  rawText?: string;
  files?: Array<File | FileAttachment>;
  images?: ImageAttachment[];
};

export interface PlannerLifecycleOptions {
  state: Snapshot;
  config: Config;
  routeType: PlanRouteType;
  planMode: PlanMode;
  landingGoal: string;
  goal: string;
  effectiveMessages: ChatMessage[];
  sessionEntries: ChatMessage[];
  isBootstrapReady: boolean;
  isPlanning: boolean;
  active: boolean;
  completionNotifications: boolean;
  repositoryStatus: { repository?: string; valid: boolean; error?: string | null } | null | undefined;
  envOverrides: Record<string, string>;
  recoveredPlanning: PlanningSummary | null;
  failedPlanning: PlanningSummary | null;
  snapshots: RunSnapshotStore;
  planningRecovery: PlanningRecovery;
  planningAbortControllerRef: MutableRefObject<AbortController | null>;
  liveWorkRef: MutableRefObject<boolean>;
  foregroundGeneration: MutableRefObject<number>;
  messagesByRunRef: MutableRefObject<Map<string, ChatMessage[]>>;
  pendingToolArgsRef: MutableRefObject<Map<string, any>>;
  landingComposerDraftsRef: MutableRefObject<ComposerDrafts>;
  setState: SetState<Snapshot>;
  setPlannerStream: SetState<PlannerStreamState>;
  queuePlannerStream: SetState<PlannerStreamState>;
  setIsPlanning: SetState<boolean>;
  setGoal: SetState<string>;
  setLandingGoal: SetState<string>;
  setRouteType: (route: PlanRouteType) => void;
  setSelected: SetState<string>;
  setError: SetState<string>;
  setModal: (modal: "settings" | "editor" | "approval" | "search" | null) => void;
  setSessionEntries: SetState<ChatMessage[]>;
  setEditingMessage: SetState<ChatMessage | null>;
  setEditPrefillText: SetState<string>;
  setRunLabels: SetState<Record<string, string>>;
  setRunModes: SetState<Record<string, PlanMode>>;
  setRecentlyAddedNodeNames: SetState<Set<string>>;
  setRecentlyAddedEdgeIds: SetState<Set<string>>;
  beginLocalWork: (token: unknown, runId: string) => void;
  endLocalWork: (token: unknown) => void;
  noteRunMessage: (runId: string, repository: string, promote?: boolean) => void;
  recordRunToWorkspace: (runId: string, repository: string, replacedId?: string) => void;
  replaceProvisionalRunId: (oldId: string, newId: string, label: string, repository: string) => void;
  removeProvisionalRunId: (id: string, failureSummary?: PlanningSummary) => void;
  applyForegroundSnapshot: (snapshot: Snapshot, generation: number, composerMutation?: boolean) => boolean;
  requireRepository: (repository: string) => Promise<void>;
  run: (work: () => Promise<boolean | void>) => Promise<boolean>;
  cancelNavigation: () => void;
}

export function usePlannerLifecycle(options: PlannerLifecycleOptions) {
  const {
    state, config, routeType, planMode, landingGoal, goal, effectiveMessages, sessionEntries,
    isBootstrapReady, isPlanning, active, completionNotifications, repositoryStatus, envOverrides,
    recoveredPlanning, failedPlanning, snapshots, planningRecovery, planningAbortControllerRef,
    liveWorkRef, foregroundGeneration, messagesByRunRef, pendingToolArgsRef, landingComposerDraftsRef,
    setState, setPlannerStream, queuePlannerStream, setIsPlanning, setGoal, setLandingGoal,
    setRouteType, setSelected, setError, setModal, setSessionEntries, setEditingMessage,
    setEditPrefillText, setRunLabels, setRunModes, setRecentlyAddedNodeNames, setRecentlyAddedEdgeIds,
    beginLocalWork, endLocalWork, recordRunToWorkspace, replaceProvisionalRunId, noteRunMessage,
    removeProvisionalRunId, applyForegroundSnapshot, requireRepository, run, cancelNavigation,
  } = options;

  const rememberRunLabel = (runId: string, label: string) => setRunLabels(previous => {
    if (previous[runId]) return previous;
    const next = { ...previous, [runId]: label };
    writeStorageJson(STORAGE_KEYS.runLabels, next);
    return next;
  });
  const rememberRunMode = (runId: string, mode: PlanMode) => setRunModes(previous => {
    if (previous[runId]) return previous;
    const next = { ...previous, [runId]: mode };
    writeStorageJson(STORAGE_KEYS.runModes, next);
    return next;
  });

  const startPlanGoal = (
    inputGoal?: string,
    plannerOptions?: PlannerStartOptions,
    mode?: PlanMode,
    revisionRunId?: string,
    forceFresh?: boolean,
    editedMessage?: ChatMessage,
    allowWhilePlanning = false,
    continuePlanningId?: string,
  ): { accepted: boolean; completion: Promise<boolean> } => {
    const targetGoal = (inputGoal !== undefined ? inputGoal : (landingGoal || goal)).trim();
    if (!targetGoal) return { accepted: false, completion: Promise.resolve(false) };
    if (!isBootstrapReady) {
      setError(t("正在加载后端设置，请稍后重试；若加载失败，请在侧边栏重试。"));
      return { accepted: false, completion: Promise.resolve(false) };
    }
    if (isPlanning && !allowWhilePlanning) {
      setError(t("另一个对话仍在规划中；请等待规划完成后再提交新对话，旧会话不会被中断。"));
      return { accepted: false, completion: Promise.resolve(false) };
    }

    const planningGeneration = foregroundGeneration.current;
    if (!revisionRunId || forceFresh) resetPresentedCardIds();

    const isContinuing = !forceFresh && Boolean(
      revisionRunId || (routeType === "graph" && state.graph.nodes.length > 0 && state.runId),
    );
    const effectiveRevisionRunId = !forceFresh
      ? (revisionRunId || (isContinuing ? state.runId : undefined))
      : undefined;
    const liveRevision = isContinuing && state.approved && (active || state.phase === "running");
    const effectiveMode: PlanMode = mode || (isContinuing ? "graph" : planMode);
    const targetRepo = config.repository;
    if (!targetRepo) {
      setError(t("请先在左侧工作区选择工作文件夹"));
      return { accepted: false, completion: Promise.resolve(false) };
    }
    if (repositoryStatus?.repository === targetRepo && !repositoryStatus.valid) {
      setError(repositoryStatus.error || t("正在确认项目绑定，请稍后重试。"));
      return { accepted: false, completion: Promise.resolve(false) };
    }

    const requiredModels = planningModelRoles(effectiveMode).map(role => ({
      label: modelRoles.find(item => item.id === role)!.label,
      model: roleModelConfig(config, role, envOverrides).model,
    }));
    for (const { label, model } of requiredModels) {
      if (!model) {
        setModal("settings");
        setError(t("请先在设置中配置 {0} 的模型。", label));
        return { accepted: false, completion: Promise.resolve(false) };
      }
      const [provider, modelId] = model.split("/", 2);
      if (!provider || !modelId) {
        setModal("settings");
        setError(t("{0} 模型标识 \"{1}\" 需使用 provider/model 格式。", label, model));
        return { accepted: false, completion: Promise.resolve(false) };
      }
    }
    const catalog = providerAuth.getCachedCatalog();
    if (catalog) {
      for (const { label, model } of requiredModels) {
        const providerId = providerIdForModel(model, catalog.providers);
        const provider = catalog.providers.find(item => item.id === providerId);
        if (provider && !provider.configured) {
          setModal("settings");
          setError(t("{0} 所选服务商 \"{1}\" 尚未认证，请在设置中配置 API Key 或登录。", label, provider.name || providerId));
          return { accepted: false, completion: Promise.resolve(false) };
        }
      }
    }

    cancelNavigation();
    const scope = planningRecovery.begin(targetRepo);
    if (completionNotifications) void requestBrowserNotificationPermission();
    let startedRunId: string | undefined;
    let provisionalRunId: string | undefined;
    const landingAttachmentKey = landingDraftKey(targetRepo);
    const extensionDraftId = isContinuing ? undefined : plannerOptions?.extensionDraftId;
    const extensionKey = ComposerDrafts.extensionKey(landingAttachmentKey, effectiveMode);
    const rawLandingGoal = plannerOptions?.rawText !== undefined
      ? plannerOptions.rawText
      : stripManagedAttachmentMentions(targetGoal);
    let clearedLandingAttachments: ComposerDraftAttachment[] = [];
    let restoredLandingAttachments = false;
    const messageId = editedMessage?.id || `msg-${plannerOptions?.requestId ?? Date.now()}`;

    if (!isContinuing) {
      // Claim before dispatch, not when the stream ends: another home draft
      // can be started while this one runs, and rejection may restore this ID.
      const drafts = landingComposerDraftsRef.current.extensionDraftIds;
      if (extensionDraftId && drafts.get(extensionKey) === extensionDraftId) drafts.delete(extensionKey);
      provisionalRunId = `pending-${Date.now()}`;
      setGoal("");
      setLandingGoal("");
      clearLandingDraft(targetRepo);
      clearedLandingAttachments = [...landingComposerDraftsRef.current.attachments(landingAttachmentKey)];
      landingComposerDraftsRef.current.clearAttachments(landingAttachmentKey, { revoke: false });
      landingComposerDraftsRef.current.clearAttachments(landingDraftKey(undefined));
      setIsPlanning(true);
      beginLocalWork(scope, provisionalRunId);
      setRouteType(effectiveMode);
      setSelected("");
      recordRunToWorkspace(provisionalRunId, targetRepo);
      setRunLabels(previous => ({ ...previous, [provisionalRunId!]: targetGoal }));
      setRunModes(previous => {
        const next = { ...previous, [provisionalRunId!]: effectiveMode };
        writeStorageJson(STORAGE_KEYS.runModes, next);
        return next;
      });

      const files = plannerOptions?.files && plannerOptions.files.length > 0
        ? plannerOptions.files.map(file => ({ name: file.name, size: file.size, type: file.type }))
        : undefined;
      const newMessage: ChatMessage = {
        ...editedMessage,
        id: messageId,
        parentId: null,
        role: "user",
        text: plannerOptions?.displayText !== undefined ? plannerOptions.displayText : targetGoal,
        images: plannerOptions?.images,
        files: files || editedMessage?.files,
        timestamp: Date.now(),
        runId: provisionalRunId,
      };
      setSessionEntries(previous => !editedMessage && previous.length > 0 && previous[0].versions
        ? [{ ...previous[0], text: newMessage.text, images: newMessage.images, files: newMessage.files,
          timestamp: newMessage.timestamp, runId: newMessage.runId }]
        : [newMessage]);
      setPlannerStream({
        runId: provisionalRunId,
        stage: effectiveMode === "graph" ? "planning" : "idle",
        items: [], plannerMessageStart: 0, representedPlanningIds: [], isContinuation: false,
        startedAt: Date.now(), plannerThinking: "", plannerThinkingActive: false, plannerText: "", tools: [], compacting: false,
      });
      setState({ ...emptySnapshot, runId: provisionalRunId, planType: effectiveMode,
        config: { ...config, repository: targetRepo }, graph: { nodes: [], edges: [], originalGoal: targetGoal } });
    } else {
      setIsPlanning(true);
      if (effectiveRevisionRunId) beginLocalWork(scope, effectiveRevisionRunId);
      const files = plannerOptions?.files && plannerOptions.files.length > 0
        ? plannerOptions.files.map(file => ({ name: file.name, size: file.size, type: file.type }))
        : undefined;
      const parentId = sessionEntries.length > 0 ? sessionEntries[sessionEntries.length - 1].id : null;
      const newMessage: ChatMessage = {
        ...editedMessage,
        id: messageId,
        parentId,
        role: "user",
        text: plannerOptions?.displayText !== undefined ? plannerOptions.displayText : targetGoal,
        images: plannerOptions?.images,
        files: files || editedMessage?.files,
        timestamp: Date.now(), runId: effectiveRevisionRunId, animateAppear: !editedMessage,
      };
      if (!editedMessage && !continuePlanningId) setSessionEntries(previous => [...(previous.length ? previous : effectiveMessages), newMessage]);
      setPlannerStream(previous => ({ ...previous, runId: effectiveRevisionRunId || previous.runId, stage: "planning", isContinuation: true,
        plannerMessageStart: continuePlanningId ? 0 : 1, startedAt: Date.now(),
        items: continuePlanningId ? [] : [{ id: newMessage.id, type: "text", role: "user",
          content: plannerOptions?.displayText || targetGoal, timestamp: Date.now(), animateAppear: !editedMessage }],
        plannerThinking: "", plannerThinkingActive: false, plannerText: "" }));
    }

    setEditingMessage(null);
    setEditPrefillText("");
    setError("");

    const completion = run(async () => {
      let abortController: AbortController | null = null;
      let failureSummary: PlanningSummary | undefined;
      try {
        if (!planningRecovery.current(scope)) return;
        let planInTag = false;
        let receivedAuthoritativePreview = false;
        const graphEditQueue = new PlannerGraphEditQueue();
        const previewKnownNodes = new Set((isContinuing ? state.graph.nodes : []).map(node => node.id));
        const previewKnownEdges = new Set((isContinuing ? state.graph.edges : []).map(edge => graphEdgeId(edge)));
        abortController = new AbortController();
        planningAbortControllerRef.current = abortController;

        const snapshot = await runtimeService.planGoalStream(targetGoal, config, event => {
          if (event.type === "run_started" && event.runId && !startedRunId) {
            startedRunId = event.runId;
            // A new card is already at the top. Reopening a failed turn or
            // replacing an existing message is not a new send.
            if (!continuePlanningId && (!isContinuing || !editedMessage)) noteRunMessage(event.runId, targetRepo, isContinuing);
          }
          if (event.type === "complete" && event.snapshot?.runId) startedRunId = event.snapshot.runId;
          if (startedRunId && snapshots.isDeleted(startedRunId)) return;
          if (!planningRecovery.current(scope)) {
            if (event.type === "run_started" && event.runId) {
              if (provisionalRunId) replaceProvisionalRunId(provisionalRunId, event.runId, targetGoal, targetRepo);
              else {
                recordRunToWorkspace(event.runId, targetRepo);
                rememberRunLabel(event.runId, truncateRunLabel(state.graph.originalGoal || targetGoal));
                rememberRunMode(event.runId, effectiveMode);
              }
            }
            if (event.type === "complete" && event.snapshot?.runId) {
              if (provisionalRunId) replaceProvisionalRunId(provisionalRunId, event.snapshot.runId, targetGoal, event.snapshot.config?.repository || targetRepo);
              else {
                recordRunToWorkspace(event.snapshot.runId, event.snapshot.config?.repository || targetRepo);
                rememberRunMode(event.snapshot!.runId, effectiveMode);
              }
              snapshots.commit(event.snapshot, { view: "background" });
              endLocalWork(scope);
            } else if (event.type === "error") endLocalWork(scope);
            return;
          }

          if (event.type === "run_started" && event.runId) {
            const runId = event.runId;
            if (provisionalRunId) replaceProvisionalRunId(provisionalRunId, runId, targetGoal, targetRepo);
            else {
              setPlannerStream(previous => ({ ...previous, runId }));
              recordRunToWorkspace(runId, targetRepo);
              setState(previous => ({ ...previous, runId }));
              setSessionEntries(previous => {
                const updated = previous.map(message => !message.runId ? { ...message, runId } : message);
                messagesByRunRef.current.set(runId, updated);
                return updated;
              });
              rememberRunLabel(runId, truncateRunLabel(state.graph.originalGoal || targetGoal));
              rememberRunMode(runId, effectiveMode);
            }
          } else if (event.type === "route_decision") {
            if (event.planType) {
              setRouteType(event.planType);
              if (event.planType === "graph") setPlannerStream(previous => ({ ...previous, stage: "planning" }));
            }
          } else if (event.type === "graph_preview" && event.graph) {
            receivedAuthoritativePreview = true;
            const revisionBecameActive = isContinuing && state.approved && liveWorkRef.current;
            if (!liveRevision && !revisionBecameActive) {
              const previewGraph = event.graph;
              const nextNodeIds = new Set(previewGraph.nodes.map(node => node.id));
              const nextEdgeIds = new Set(previewGraph.edges.map(edge => graphEdgeId(edge)));
              const addedNames = [...nextNodeIds].filter(id => !previewKnownNodes.has(id));
              const addedIds = [...nextEdgeIds].filter(id => !previewKnownEdges.has(id));
              previewKnownNodes.clear();
              for (const id of nextNodeIds) previewKnownNodes.add(id);
              previewKnownEdges.clear();
              for (const id of nextEdgeIds) previewKnownEdges.add(id);
              setState(previous => ({ ...previous, graph: previewGraph, plan: null }));
              if (addedNames.length > 0) {
                setRecentlyAddedNodeNames(previous => new Set([...previous, ...addedNames]));
                setTimeout(() => setRecentlyAddedNodeNames(previous => {
                  const next = new Set(previous);
                  for (const name of addedNames) next.delete(name);
                  return next;
                }), 1200);
              }
              if (addedIds.length > 0) {
                setRecentlyAddedEdgeIds(previous => new Set([...previous, ...addedIds]));
                setTimeout(() => setRecentlyAddedEdgeIds(previous => {
                  const next = new Set(previous);
                  for (const id of addedIds) next.delete(id);
                  return next;
                }), 1200);
              }
            }
          } else if (event.type === "planner") {
            queuePlannerStream(previous => previous.stage !== "planning" ? { ...previous, stage: "planning" } : previous);
            const plannerEvent = event.event;
            if (plannerEvent?.type === "extension_error") {
              setPlannerStream(previous => applyPlannerExtensionError(previous, plannerEvent));
            } else if (plannerEvent?.type === "message_start" && plannerEvent.message?.role === "user") {
              const content = plannerEvent.message.content;
              const steerId = plannerContentSteerId(content);
              setPlannerStream(previous => applyPlannerUserMessageStart(previous, content, steerId));
            } else if (plannerEvent?.type === "agent_end" || plannerEvent?.type === "agent_settled") {
              setPlannerStream(settlePlannerTurn);
            } else if (plannerEvent?.type === "message_start" && plannerEvent.message?.role === "assistant") {
              graphEditQueue.clear();
              setPlannerStream(previous => ({ ...previous, items: closeThinkingItems(previous.items), plannerMessageStart: previous.items.length }));
            } else if (plannerEvent?.type === "message_update") {
              const assistantEvent = plannerEvent.assistantMessageEvent;
              if (assistantEvent?.type === "toolcall_start" || assistantEvent?.type === "toolcall_end") {
                const part = assistantEvent.type === "toolcall_end" ? assistantEvent.toolCall : assistantEvent.partial?.content?.[assistantEvent.contentIndex];
                const toolCallId = assistantEvent.id || part?.id;
                const toolName = assistantEvent.toolName || part?.name;
                const args = assistantEvent.arguments || part?.arguments;
                if (assistantEvent.type === "toolcall_end" && (toolCallId || toolName)) pendingToolArgsRef.current.set(toolCallId || toolName, args || {});
                setPlannerStream(previous => applyPlannerToolCallUpdate(previous, assistantEvent));
              } else if (["thinking_start", "thinking_delta", "thinking_end"].includes(assistantEvent?.type)) {
                queuePlannerStream(previous => applyPlannerThinkingUpdate(previous, assistantEvent));
              } else if (assistantEvent?.type === "text_delta") {
                const split = splitThinkingTagDelta(assistantEvent.delta || "", planInTag);
                planInTag = split.inTag;
                queuePlannerStream(previous => applyPlannerTextDelta(previous, split.thinkChunk, split.textChunk, split.inTag));
              }
            } else if (plannerEvent?.type === "message_end" && plannerEvent.message?.role === "assistant") {
              setPlannerStream(previous => applyPlannerAssistantMessageEnd(previous, plannerEvent.message));
            } else if (plannerEvent?.type === "tool_execution_start") {
              if (plannerEvent.toolCallId || plannerEvent.toolName) pendingToolArgsRef.current.set(plannerEvent.toolCallId || plannerEvent.toolName, plannerEvent.args || {});
              if (plannerEvent.toolName === "edit_graph") graphEditQueue.start(plannerEvent.toolCallId);
              setPlannerStream(previous => applyPlannerToolExecutionStart(previous, plannerEvent));
            } else if (plannerEvent?.type === "tool_execution_end") {
              const resultText = (plannerEvent.result?.content ?? []).filter((item: any) => item.type === "text").map((item: any) => item.text).join("\n");
              const rawExitCode = plannerEvent.result?.details?.exitCode;
              const exitCode = typeof rawExitCode === "number" ? rawExitCode : null;
              const isError = !!(plannerEvent.isError || plannerEvent.result?.isError || (exitCode !== null && exitCode !== 0));
              const truncated = !!(plannerEvent.result?.details?.truncation?.truncated || resultText.includes("[Showing lines") || resultText.includes("Full output:"));
              const savedArgs = pendingToolArgsRef.current.get(plannerEvent.toolCallId) || pendingToolArgsRef.current.get(plannerEvent.toolName) || {};
              if (plannerEvent.toolCallId) pendingToolArgsRef.current.delete(plannerEvent.toolCallId);
              const args = plannerEvent.args || savedArgs;
              const graphResult = { toolName: plannerEvent.toolName, args, isError };
              const readyResults = plannerEvent.toolName === "edit_graph" ? graphEditQueue.finish(plannerEvent.toolCallId, graphResult) : [];
              const revisionBecameActive = isContinuing && state.approved && liveWorkRef.current;
              for (const result of readyResults) {
                if (receivedAuthoritativePreview || result.isError || liveRevision || revisionBecameActive) continue;
                if (result.toolName === "edit_graph") {
                  const nodeEdits = plannerNodeEdits(result.args);
                  const edgeEdits = plannerEdgeEdits(result.args);
                  if (nodeEdits.length > 0 || edgeEdits.length > 0) {
                    const addedNames = nodeEdits.filter(edit => !edit.delete && !previewKnownNodes.has(edit.id)).map(edit => edit.id);
                    for (const edit of nodeEdits) edit.delete ? previewKnownNodes.delete(edit.id) : previewKnownNodes.add(edit.id);
                    const addedIds = edgeEdits.filter(edit => !edit.delete).map(edit => graphEdgeId(edit));
                    setState(previous => applyPlannerGraphEditsToState(previous, nodeEdits, edgeEdits));
                    if (addedNames.length > 0) {
                      setRecentlyAddedNodeNames(previous => new Set([...previous, ...addedNames]));
                      setTimeout(() => setRecentlyAddedNodeNames(previous => {
                        const next = new Set(previous);
                        for (const name of addedNames) next.delete(name);
                        return next;
                      }), 1200);
                    }
                    if (addedIds.length > 0) {
                      setRecentlyAddedEdgeIds(previous => new Set([...previous, ...addedIds]));
                      setTimeout(() => setRecentlyAddedEdgeIds(previous => {
                        const next = new Set(previous);
                        for (const id of addedIds) next.delete(id);
                        return next;
                      }), 1200);
                    }
                  }
                }
              }
              setPlannerStream(previous => applyPlannerToolExecutionEnd(previous, plannerEvent, resultText, exitCode, isError, truncated, args));
            } else if (["compaction_start", "compaction_end", "compaction"].includes(plannerEvent?.type)) {
              queuePlannerStream(previous => applyPlannerCompaction(previous, plannerEvent));
            } else if (plannerEvent?.type === "entry_appended" && plannerEvent.entry?.type === "usage") {
              queuePlannerStream(previous => applyPlannerEntryAppended(previous, plannerEvent));
            }
          } else if (event.type === "error") {
            endLocalWork(scope);
            if (event.error && !isPlannerStop(event.error)) setPlannerStream(previous => appendPlannerError(previous, event.error!));
            void planningRecovery.finish(scope, event.summary, event.planningId);
          } else if (event.type === "complete" && event.snapshot) {
            const applied = applyForegroundSnapshot(event.snapshot, foregroundGeneration.current);
            endLocalWork(scope);
            setIsPlanning(false);
            if (applied) setRouteType(deduceRouteType(event.snapshot));
            const planningId = event.snapshot.planningId;
            if (planningId) setPlannerStream(previous => previous.representedPlanningIds.includes(planningId)
              ? previous : { ...previous, representedPlanningIds: [...previous.representedPlanningIds, planningId] });
            void planningRecovery.finish(scope);
          }
        }, effectiveMode, abortController.signal, plannerOptions?.images, effectiveRevisionRunId, continuePlanningId, extensionDraftId);

        endLocalWork(scope);
        if (!planningRecovery.current(scope) || snapshots.isDeleted(snapshot.runId)) return;
        rememberRunMode(snapshot.runId, effectiveMode);
        void planningRecovery.finish(scope);
        setPlannerStream(previous => ({ ...previous, runId: snapshot.runId, items: closeThinkingItems(previous.items),
          representedPlanningIds: snapshot.planningId && !previous.representedPlanningIds.includes(snapshot.planningId)
            ? [...previous.representedPlanningIds, snapshot.planningId] : previous.representedPlanningIds,
          stage: "completed", startedAt: undefined }));
      } catch (error: any) {
        if (!planningRecovery.current(scope)) return;
        const restoreCommittedGraph = async () => {
          if (!isContinuing) return;
          const runId = effectiveRevisionRunId || state.runId;
          if (!runId || runId.startsWith("pending-")) return;
          try {
            const since = snapshots.capture();
            const durable = await runtimeService.snapshotForRun(runId);
            if (planningRecovery.current(scope) && planningGeneration === foregroundGeneration.current) {
              snapshots.selectRead(durable, since, candidate => snapshotBelongsToWorkspace(candidate, targetRepo));
            }
          } catch { }
        };
        if (provisionalRunId && !startedRunId) {
          setGoal(targetGoal);
          setLandingGoal(rawLandingGoal);
          saveLandingDraft(targetRepo, rawLandingGoal);
          const drafts = landingComposerDraftsRef.current.extensionDraftIds;
          // A dead or expired process cannot be restored on the next send.
          if (extensionDraftId && !drafts.has(extensionKey) && !error?.info?.message?.startsWith('Extension draft not found')) {
            drafts.set(extensionKey, extensionDraftId);
          }
          if (clearedLandingAttachments.length > 0 && landingComposerDraftsRef.current.attachments(landingAttachmentKey).length === 0) {
            landingComposerDraftsRef.current.setAttachments(landingAttachmentKey, clearedLandingAttachments, { revokeReplaced: false });
            restoredLandingAttachments = true;
          }
        }
        const isAbort = error?.name === "AbortError" || String(error?.message || error).includes("AbortError") || String(error?.message || error).includes("The user aborted a request");
        const errorMessage = String(error?.message || error);
        if (isAbort || isPlannerStop(errorMessage)) {
          setPlannerStream(stopPlannerStream);
          void restoreCommittedGraph();
          return;
        }
        setError(errorMessage);
        void restoreCommittedGraph();
        if (provisionalRunId && !startedRunId) failureSummary = error?.summary ?? {
          planningId: "", roles: {}, totalPlanningDuration: 0, modelDuration: 0, status: "failed", error: errorMessage,
          createdAt: Date.now(), repository: targetRepo, planType: effectiveMode, goal: targetGoal, runId: "",
        };
        void planningRecovery.finish(scope, error?.summary, error?.planningId);
        setPlannerStream(previous => appendPlannerError(previous, errorMessage, true));
      } finally {
        if (!restoredLandingAttachments && clearedLandingAttachments.length > 0 && typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
          for (const item of clearedLandingAttachments) if (item.previewIsObjectUrl && item.imagePreview) {
            unregisterImageBlobUrl(item.imagePreview);
            URL.revokeObjectURL(item.imagePreview);
          }
        }
        endLocalWork(scope);
        if (abortController && planningAbortControllerRef.current === abortController) planningAbortControllerRef.current = null;
        if (provisionalRunId && !startedRunId) {
          removeProvisionalRunId(provisionalRunId, failureSummary);
          if (planningRecovery.current(scope)) setGoal(targetGoal);
        }
        if (planningRecovery.current(scope)) setIsPlanning(false);
      }
    });
    return { accepted: true, completion };
  };

  const continuePlanner = () => {
    const previous = failedPlanning ?? state.planning;
    if (!previous || previous.status !== "failed" || previous.planType !== "graph" || !state.runId || previous.runId !== state.runId || !previous.planningId) return false;
    return startPlanGoal(previous.goal || state.graph.originalGoal || goal, undefined, "graph", state.runId, false, undefined, false, previous.planningId).accepted;
  };
  const handlePlanGoal = (...args: Parameters<typeof startPlanGoal>): Promise<boolean> => {
    const result = startPlanGoal(...args);
    return result.accepted ? result.completion : Promise.resolve(false);
  };
  return { startPlanGoal, handlePlanGoal, continuePlanner };
}

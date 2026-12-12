import { t, localizeError } from "./i18n";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { AlertTriangle, LoaderCircle, X } from "lucide-react";
import { motion, AnimatePresence } from "motion/react";
import {
  defaultConfig, emptyGraph, emptySnapshot, normalizeMaxFeedback, normalizeMaxParallel, type Config,
  type Graph, type HostPreflight, type ManualNodeRequest, type PinDotColor, type ProjectItem, type
  WorkspaceDirectory, type Snapshot, type PlanRouteType, type PlanningSummary,
  type PlanMode, type ChatMessage, type ImageAttachment, type FileAttachment, type
  ConversationModelConfig, type OpenWorkspaceFileRequest,
} from "./types";
import { parseMessageAttachmentsAndText } from "./utils/attachmentUtils";
import { stripManagedAttachmentMentions, truncateRunLabel } from "./utils/attachmentPath";
import { tokens } from "./tokens";
import { runtimeService } from "./services/runtime";
import { createRunNavigation } from "./services/runNavigation";
import {
  getGitBootstrapStatus,
  retryGitBootstrap,
  type GitBootstrapStatus,
} from "./services/gitBootstrap";
import {
  DesktopBackendError, getDesktopBackendState, resolveBackendBaseUrl,
  subscribeDesktopBackendState,
} from "./services/apiBase";
import { DesktopTitlebar, useDesktopTitlebar } from "./components/layout/DesktopTitlebar";
import { enableRuntimeEvents, subscribeHookRunChanges, subscribeRuntimeEventsStatus } from "./services/runtimeEvents";
import { invalidateTranscriptCaches } from "./services/transcriptCache";
import { prefetchFileChangeSummary } from "./services/fileChanges";
import { unregisterImageBlobUrl } from "./services/originalImagePreview";
import { providerAuth } from "./services/providerAuth";
import { ComposerModels } from "./services/composerCommands";
import { applyModelConfig, modelRoles, planningModelRoles, providerIdForModel, roleModelConfig } from "./modelConfig";
import { useRepositoryStatus } from "./hooks/useRepositoryStatus";
import { useConfigPersistence } from "./hooks/useConfigPersistence";
import { deduceRouteType } from "./services/executionRoute";
import { createPlanningRecovery } from "./services/planningRecovery";
import { useStartupPlannerRecovery } from "./hooks/useStartupPlannerRecovery";
import { plannerContentSteerId } from "./services/plannerText";
import { plannerSteerOwner } from "./services/plannerSteers";
import { initialPlannerStream, stopPlannerStream } from "./services/plannerStream";
import { useSnapshotState } from "./hooks/useSnapshotState";
import { useConversationTranscriptCache } from "./hooks/useConversationTranscriptCache";
import { useFrameBatchedState } from "./hooks/useFrameBatchedState";
import { useStableCallback } from "./hooks/useStableCallback";
import { resetPresentedCardIds } from "./services/cardAnimations";
import { graphEdgeId, useGraphElements } from "./hooks/useGraphElements";
import { selectedMergerNode } from "./lib/graphNodeIdentity";
import type { ConversationSearchMatch } from "./services/apiContract.generated";
import { createUuid } from "./lib/uuid";
import { runHasActiveExecutions } from "./lib/runPhase";
import { ComposerDrafts, type ComposerDraftAttachment } from "./services/composerDrafts";
import { nodeInstructionText, steerRollbackKey } from "./lib/pendingSteers";
import { useSnapshotPolling } from "./hooks/useSnapshotPolling";
import { usePlannerLifecycle } from "./hooks/usePlannerLifecycle";
import { useRunIndicators } from "./hooks/useRunIndicators";
import { useAppUpdater } from "./hooks/useAppUpdater";
import { Sidebar } from "./components/layout/Sidebar";
import { UpdateBanner } from "./components/UpdateBanner";
import {
  normalizeWorkspacePath,
  orderProjects,
  pinRunInWorkspace,
  reconcileWorkspaceConversations,
  removeWorkspaceRuns,
  reorderRunsInWorkspace,
  reorderSubset,
  selectWorkspaceProject,
  snapshotBelongsToWorkspace,
  unpinRunInWorkspace,
  workspaceKey,
} from "./services/workspaceConversations";
import { landingDraftKey, loadLandingDraft, saveLandingDraft, clearLandingDraft } from "./services/landingDraft";
import { applyAccentColor, useAccentColor, useCompletionNotifications, useLandingBackground } from "./services/displayPreferences";
import { requestBrowserNotificationPermission, subscribeDesktopNotificationClicks } from "./services/completionNotifications";
import { STORAGE_KEYS, readStorageJson, readStorageString, writeStorageJson, writeStorageString } from "./services/appStorage";
import { LandingView } from "./components/views/LandingView";
import { FloatingPathsBackground } from "./components/ui/floating-paths";
import { WorkspaceTerminalHost } from "./components/terminal/WorkspaceTerminalHost";
import { WorkspaceTerminalContext, useWorkspaceTerminals } from "./hooks/useWorkspaceTerminals";
import { useWorkspaceRunIndex } from "./hooks/useWorkspaceRunIndex";
import type { ConfirmModalState } from "./components/modals/ConfirmModal";
import { useConversationEdits } from "./hooks/useConversationEdits";
import { useRunCompletionNotifications } from "./hooks/useRunCompletionNotifications";
import { useWorkbenchLoading } from "./hooks/useWorkbenchLoading";

const ApprovalModal = lazy(() => import("./components/modals/ApprovalModal"));
const ConfirmModal = lazy(() =>
  import("./components/modals/ConfirmModal").then(module => ({ default: module.ConfirmModal }))
);
const SettingsModal = lazy(() => import("./components/modals/SettingsModal"));
const EditorModal = lazy(() => import("./components/modals/EditorModal"));
const SearchModal = lazy(() => import("./components/modals/SearchModal"));


// A conversation without an explicit override keeps the model composition it
// was created with. Snapshots always describe their own Run, never whichever
// conversation happened to save settings last.
function snapshotModelConfig(snapshot: Snapshot | null | undefined, repository: string): ConversationModelConfig | null {
  if (!snapshot?.runId || !snapshotBelongsToWorkspace(snapshot, repository)) return null;
  if (snapshot.modelConfig) return snapshot.modelConfig;
  const config = snapshot.config;
  if (!config) return null;
  return {
    model: config.model,
    thinkingLevel: config.thinkingLevel,
    roleModels: config.roleModels,
  };
}

const layoutFocusContainerSelector = ".main, .main-view-stage, .workspace-view-wrapper, .workbench, .initial-query-scroll";

function handleLayoutEnterKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
  if (event.key !== "Enter" || event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
  const target = event.target;
  if (!(target instanceof HTMLElement)) return;
  if (!target.matches(layoutFocusContainerSelector)) return;
  // WebView2 can promote a clicked scroll surface to the layout focus host.
  // Enter has no action there, and leaving that focus active paints a frame
  // around the whole workspace in the native client.
  event.preventDefault();
  (document.activeElement instanceof HTMLElement ? document.activeElement : target).blur();
}

export default function App() {
  const landingBackground = useLandingBackground();
  const accentColor = useAccentColor();
  const completionNotifications = useCompletionNotifications();
  const openNotificationRunRef = useRef<(runId: string) => void>(() => {});
  useEffect(() => {
    applyAccentColor(accentColor);
  }, [accentColor]);
  useEffect(() => {
    if (typeof document === "undefined") return;
    const syncVisibility = () => {
      document.documentElement.classList.toggle("window-inactive", document.hidden);
    };
    syncVisibility();
    document.addEventListener("visibilitychange", syncVisibility);
    return () => {
      document.removeEventListener("visibilitychange", syncVisibility);
      document.documentElement.classList.remove("window-inactive");
    };
  }, []);
  const [state, setState, snapshots] = useSnapshotState(emptySnapshot);
  const activity = useSyncExternalStore(snapshots.subscribeView, snapshots.getActivity);
  const [projects, setProjects] = useState<ProjectItem[]>(() => {
    const items = readStorageJson(STORAGE_KEYS.projects);
    if (!Array.isArray(items)) return [];
    // Match the order bootstrap derives from saved drag order or `lastOpened`;
    // otherwise the first authoritative sort visibly rearranges restored cards.
    return orderProjects(items, readStorageJson(STORAGE_KEYS.projectOrder));
  });
  const [config, setConfig] = useState<Config>(() => {
    let initialConfig: Config = { ...defaultConfig };
    const parsed = readStorageJson(STORAGE_KEYS.config);
    if (parsed) {
      initialConfig = { ...initialConfig, ...parsed, model: "", maxFeedback: normalizeMaxFeedback(parsed.maxFeedback) };
    }
    if (projects.length) {
      initialConfig.repository = selectWorkspaceProject(projects, readStorageString(STORAGE_KEYS.lastWorkspace) ?? "")?.path ?? "";
    }
    return {
      ...initialConfig,
      repository: normalizeWorkspacePath(initialConfig.repository),
      maxFeedback: normalizeMaxFeedback(initialConfig.maxFeedback),
      maxParallel: normalizeMaxParallel(initialConfig.maxParallel),
    };
  });
  // Model defaults for new conversations. A settings save inside a conversation
  // records a conversation override instead of replacing these defaults.
  const [defaultSettings, setDefaultSettings] = useState<Config>(() => ({ ...config }));
  const [repoInfo, setRepoInfo] = useState<WorkspaceDirectory | null>(null);
  const [envOverrides, setEnvOverrides] = useState<Record<string, string>>({});
  const repositoryStatus = useRepositoryStatus(config.repository);
  const repositoryBlocked = !!config.repository && repositoryStatus?.valid === false;
  const requireRepository = async (repository: string) => {
    const status = await runtimeService.repositoryStatus(repository);
    if (!status.valid) throw new Error(status.error || t("项目绑定已失效，请重新选择目录。"));
  };
  const [goal, setGoal] = useState("");
  const [landingGoal, setLandingGoal] = useState<string>(() => loadLandingDraft(config.repository));

  useEffect(() => {
    setLandingGoal(loadLandingDraft(config.repository));
    if (config.repository) {
      const targetKey = landingDraftKey(config.repository);
      const unboundKey = landingDraftKey(undefined);
      const landingDrafts = landingComposerDraftsRef.current;
      if (landingDrafts.attachments(targetKey).length === 0) {
        landingDrafts.moveAttachments(unboundKey, targetKey);
      }
    }
  }, [config.repository]);

  const handleLandingGoalChange = useCallback((val: string) => {
    setLandingGoal(val);
    saveLandingDraft(config.repository, val);
  }, [config.repository]);
  const [selected, setSelected] = useState<string>("");
  // The Run the browser is showing. Background Planner recovery can discover a
  // turn before or after the reader navigated; only a real Run switch may reset
  // the conversation they opened.
  const displayedRunIdRef = useRef(state.runId);
  displayedRunIdRef.current = state.runId;
  const [selectedMergerId, setSelectedMergerId] = useState<string>("");
  // A merger card is only meaningful together with its owning node selection.
  useEffect(() => {
    if (!selected) setSelectedMergerId("");
  }, [selected]);
  const [modal, setModal] = useState<"settings" | "editor" | "approval" | "search" | null>(null);
  const [settingsFocus, setSettingsFocus] = useState<"updates" | null>(null);
  const [error, setError] = useState("");
  const [pendingResume, setPendingResume] = useState<{ runId: string; generation: number; error: string } | null>(null);
  const [hostPreflight, setHostPreflight] = useState<HostPreflight | null>(null);
  const [recheckingHostPreflight, setRecheckingHostPreflight] = useState(false);
  const [gitBootstrap, setGitBootstrap] = useState<GitBootstrapStatus | null>(null);
  const desktopBackend = useSyncExternalStore(
    subscribeDesktopBackendState,
    getDesktopBackendState,
    getDesktopBackendState,
  );
  const updater = useAppUpdater({ scheduleStartupCheck: true });
  const copyPromptRequestRef = useRef(0);
  const [busy, setBusy] = useState(false);
  const [isOpeningProject, setIsOpeningProject] = useState(false);
  const workbenchIdentityRef = useRef({ runId: "", key: "initial" });
  // Session-local unsent text outlives a mounted workbench, but never crosses Runs.
  const composerDraftsRef = useRef(new Map<string, ComposerDrafts>());
  const landingComposerDraftsRef = useRef(new ComposerDrafts());
  const busyOperations = useRef(0);
  const [loadingRunId, setLoadingRunId] = useState<string | null>(null);
  const [runNavigation] = useState(() => createRunNavigation(snapshots, runtimeService.snapshotForRun, setLoadingRunId));
  const foregroundGeneration = runNavigation.generation;
  useEffect(() => () => runNavigation.leave(), [runNavigation]);
  const [archivedRunIds, setArchivedRunIds] = useState<string[]>(() => readStorageJson(STORAGE_KEYS.archivedRuns) ?? []);
  const archivedRunIdSet = useMemo(() => new Set(archivedRunIds), [archivedRunIds]);
  const [pinnedRuns, setPinnedRuns] = useState<Record<string, PinDotColor>>(() => readStorageJson(STORAGE_KEYS.pinnedRuns) ?? {});
  const pinnedRunsRef = useRef(pinnedRuns);
  pinnedRunsRef.current = pinnedRuns;
  const [openedProjectSeq, setOpenedProjectSeq] = useState(0);
  // Current cache IDs only suppress re-entry motion after the index validates a
  // card; they never render a card or trigger a history read before bootstrap.
  const [initialRunIds] = useState(() => {
    const archived = new Set(readStorageJson(STORAGE_KEYS.archivedRuns) ?? []);
    return (readStorageJson(STORAGE_KEYS.workspaceRuns)?.[workspaceKey(config.repository)] ?? [])
      .filter(id => !archived.has(id));
  });
  const [isSidebarReady, setIsSidebarReady] = useState(false);
  const [isBootstrapReady, setIsBootstrapReady] = useState(false);
  useEffect(() => {
    // Selection is a local navigation preference, not a Git metadata update.
    // Wait for bootstrap so a provisional startup view cannot overwrite it.
    if (isBootstrapReady) {
      writeStorageString(STORAGE_KEYS.lastWorkspace, normalizeWorkspacePath(config.repository));
    }
  }, [config.repository, isBootstrapReady]);
  // Settings can be ready before compatibility indexing and foreground restore.
  // Directory discovery must not race either into choosing the startup view.
  const [isInitialViewReady, setIsInitialViewReady] = useState(false);
  const [runUpdatedAt, setRunUpdatedAt] = useState<Record<string, number>>({});
  const runLastSentAtRef = useRef<Record<string, number>>({});
  // Session-only mapping from a durable Run ID to the provisional card key it
  // replaced. Persisting it is pointless: pending cards do not survive reload.
  const [runCardKeys, setRunCardKeys] = useState<Record<string, string>>({});
  const acceptedSettingsRef = useRef<Config | null>(null);
  const [runLabels, setRunLabels] = useState<Record<string, string>>({});
  const [runModes, setRunModes] = useState<Record<string, PlanMode>>({});
  const { workspaceRuns, setWorkspaceRuns, workspaceRunOrderRef, syncWorkspaceRunOrder, recordRunToWorkspace, promoteRun } =
    useWorkspaceRunIndex(pinnedRunsRef, snapshots.isDeleted);
  const [supportsAmbientHooks, setSupportsAmbientHooks] = useState(false);
  const [hookRuns, setHookRuns] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => {
    const repository = config.repository;
    setHookRuns(new Set());
    if (!repository || !isInitialViewReady || !supportsAmbientHooks) return;
    let generation = 0;
    const refresh = async () => {
      const ticket = ++generation;
      try {
        const entries = await runtimeService.ambientHookRuns(repository);
        if (ticket !== generation) return;
        setHookRuns(new Set(entries.map(entry => entry.runId)));
        for (const { runId } of entries) recordRunToWorkspace(runId, repository);
        setRunLabels(previous => {
          const missing = entries.filter(entry => !previous[entry.runId]);
          return missing.length ? { ...previous, ...Object.fromEntries(missing.map(entry => [entry.runId, entry.name])) } : previous;
        });
      } catch { /* Reconcile on reconnect or when the workspace regains focus. */ }
    };
    void refresh();
    const unsubscribe = subscribeHookRunChanges(refresh);
    const stopStatus = subscribeRuntimeEventsStatus(status => { if (status.connected) void refresh(); });
    window.addEventListener("focus", refresh);
    return () => { generation++; unsubscribe(); stopStatus(); window.removeEventListener("focus", refresh); };
  }, [config.repository, isInitialViewReady, recordRunToWorkspace, supportsAmbientHooks]);
  const noteRunMessage = useCallback((id: string, repository: string, promote = true) => {
    if (!id || id.startsWith("pending-") || snapshots.isDeleted(id)) return;
    const timestamp = Date.now();
    runLastSentAtRef.current = { ...runLastSentAtRef.current, [id]: timestamp };
    writeStorageJson(STORAGE_KEYS.runLastSentAt, runLastSentAtRef.current);
    setRunUpdatedAt(previous => new Date(previous[id]).toDateString() === new Date(timestamp).toDateString()
      ? previous : { ...previous, [id]: timestamp });
    if (promote) promoteRun(id, repository);
  }, [snapshots, promoteRun]);

  const [recentlyAddedEdgeIds, setRecentlyAddedEdgeIds] = useState<Set<string>>(new Set());
  // Newly created topology nodes keep a short-lived entrance class, mirroring
  // the edge entrance animation while the Planner streams its tools.
  const [recentlyAddedNodeNames, setRecentlyAddedNodeNames] = useState<Set<string>>(new Set());
  const pendingToolArgsRef = useRef<Map<string, any>>(new Map());

  const currentRepoPath = useMemo(() => workspaceKey(config.repository), [config.repository]);
  const workspaceTerminals = useWorkspaceTerminals(config.repository);
  const runs = useMemo(() => workspaceRuns[currentRepoPath] || [], [workspaceRuns, currentRepoPath]);

  const { runIndicators, clearRunUnread, beginLocalWork, endLocalWork, transferLocalWork } = useRunIndicators(snapshots);
  const syncRunLabelFromSnapshot = useCallback((snapshot: Snapshot) => {
    if (!snapshot.runId || snapshot.runId.startsWith("pending-")) return;
    const rawLabel = snapshot.title?.trim() || snapshot.graph.originalGoal || "";
    if (!rawLabel) return;
    const label = truncateRunLabel(rawLabel);
    setRunLabels((prev) => {
      if (prev[snapshot.runId] === label || snapshots.isDeleted(snapshot.runId)) return prev;
      const updated = { ...prev, [snapshot.runId]: label };
      writeStorageJson(STORAGE_KEYS.runLabels, updated);
      return updated;
    });
  }, [snapshots]);
  useEffect(() => snapshots.onCommit(syncRunLabelFromSnapshot), [snapshots, syncRunLabelFromSnapshot]);

  const activeWorkingRunIds = useRunCompletionNotifications({
    store: snapshots, runLabels, runIndicators, activeWorkspaceKey: currentRepoPath,
    completionNotifications, openNotificationRunRef,
  });
  const allRunIdsKey = useMemo(
    () => [...new Set(Object.values(workspaceRuns).flat().filter(id => !!id && !id.startsWith("pending-")))].sort().join("\u0000"),
    [workspaceRuns],
  );
  const allRunIds = useMemo(
    () => (allRunIdsKey ? allRunIdsKey.split("\u0000") : []),
    [allRunIdsKey],
  );
  const hasActiveExecutions = runHasActiveExecutions(state);

  const [dataPath, setDataPath] = useState(() => normalizeWorkspacePath(readStorageString(STORAGE_KEYS.dataPath) || ""));

  const [isPlanning, setIsPlanning] = useState(false);
  const [confirmModal, setConfirmModal] = useState<ConfirmModalState | null>(null);
  const [failedPlanning, setFailedPlanning] = useState<PlanningSummary | null>(null);
  const [planningRecovery] = useState(() => createPlanningRecovery(runtimeService, summary => {
    setFailedPlanning(summary);
    // A newer failed attempt is the workspace's current outcome. Loading an
    // older graph must not hide it behind an automatically selected old node.
    if (summary) setSelected("");
  }));

  const replaceProvisionalRunId = (oldId: string, newId: string, label: string, repository: string) => {
    if (snapshots.isDeleted(newId)) return;
    transferLocalWork(oldId, newId);
    // Keep the sidebar card keyed by the provisional ID so adopting the durable
    // Run ID reuses the same node instead of replaying its entrance/exit.
    setRunCardKeys((prev) => (prev[newId] === oldId ? prev : { ...prev, [newId]: oldId }));
    recordRunToWorkspace(newId, repository, oldId);

    setRunLabels((prev) => {
      const copy = { ...prev };
      delete copy[oldId];
      copy[newId] = truncateRunLabel(label);
      writeStorageJson(STORAGE_KEYS.runLabels, copy);
      return copy;
    });

    setRunModes((prev) => {
      const mode = prev[oldId];
      if (!mode) return prev;
      const copy = { ...prev };
      delete copy[oldId];
      copy[newId] = mode;
      writeStorageJson(STORAGE_KEYS.runModes, copy);
      return copy;
    });

    const drafts = composerDraftsRef.current.get(oldId);
    if (drafts) {
      composerDraftsRef.current.set(newId, drafts);
      composerDraftsRef.current.delete(oldId);
    }
    // The accepted backend identity still belongs to the mounted Conversation.
    if (workbenchIdentityRef.current.runId === oldId) {
      workbenchIdentityRef.current = { ...workbenchIdentityRef.current, runId: newId };
    }
    setState((prev) => (prev.runId === oldId ? { ...prev, runId: newId } : prev));
    setPlannerStream((prev) => (prev.runId === oldId ? { ...prev, runId: newId } : prev));
    const cached = messagesByRunRef.current.get(oldId);
    if (cached) {
      messagesByRunRef.current.set(newId, cached.map(msg => ({ ...msg, runId: newId })));
      messagesByRunRef.current.delete(oldId);
    }
    setSessionEntries((prev) => {
      // Detached SSE events cannot retag the newly opened conversation's turns.
      if (!prev.some(msg => msg.runId === oldId)) return prev;
      const updated = prev.map(msg => msg.runId === oldId ? { ...msg, runId: newId } : msg);
      messagesByRunRef.current.set(newId, updated);
      return updated;
    });
  };

  const removeProvisionalRunId = (provisionalId: string, failureSummary?: PlanningSummary) => {
    const removed = new Set([provisionalId]);
    setWorkspaceRuns((prev) => {
      const updated = removeWorkspaceRuns(prev, removed);
      if (updated !== prev) writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
      return updated;
    });

    setRunLabels((prev) => {
      const copy = { ...prev };
      delete copy[provisionalId];
      writeStorageJson(STORAGE_KEYS.runLabels, copy);
      return copy;
    });

    setRunModes((prev) => {
      if (!prev[provisionalId]) return prev;
      const copy = { ...prev };
      delete copy[provisionalId];
      writeStorageJson(STORAGE_KEYS.runModes, copy);
      return copy;
    });

    // A failed foreground attempt keeps its conversation mounted so the error
    // stays visible; only a detached (user-navigated-away) attempt resets home.
    setState((prev) => (prev.runId === provisionalId
      ? (failureSummary
        ? {
          ...prev,
          runId: "",
          planningId: "",
          planType: failureSummary.planType === "graph" || failureSummary.planType === "serial" ? failureSummary.planType : prev.planType,
          planning: failureSummary,
          phase: "planning_failed",
        }
        : { ...emptySnapshot })
      : prev));
    setPlannerStream(prev => prev.runId === provisionalId ? initialPlannerStream : prev);
    setSessionEntries(prev => prev.filter(msg => msg.runId !== provisionalId));
    messagesByRunRef.current.delete(provisionalId);
  };

  useEffect(() => {
    if (state.runId && state.config?.repository) {
      recordRunToWorkspace(state.runId, state.config.repository);
    }
  }, [state.runId, state.config?.repository]);

  const [sessionEntries, setSessionEntries] = useState<ChatMessage[]>([]);
  // Keep optimistic turns scoped to their Run while navigating away. Planner
  // steer turns may not have reached the durable JSONL when the user goes home.
  const messagesByRunRef = useRef(new Map<string, ChatMessage[]>());
  const [editingMessage, setEditingMessage] = useState<ChatMessage | null>(null);
  const [editPrefillText, setEditPrefillText] = useState<string>("");
  // Steer cards the user rolled back by pausing. Their text returned to the
  // composer, so the durable `Steered` event must not render the card again.
  const [rolledBackSteers, setRolledBackSteers] = useState<Record<string, string[]>>({});
  const handleRollbackSteers = useCallback((keys: string[]) => {
    if (keys.length === 0) return;
    const rolledBack = new Set(keys);
    // Drop the optimistic card; the durable `Steered` event is filtered by the
    // same key inside the workbench.
    setSessionEntries(prev => {
      const next = prev.filter(message => {
        const key = steerRollbackKey(message);
        return !key || !rolledBack.has(key);
      });
      return next.length === prev.length ? prev : next;
    });
    setRolledBackSteers(prev => {
      const runId = state.runId;
      const merged = new Set([...(prev[runId] ?? []), ...keys]);
      return { ...prev, [runId]: [...merged] };
    });
  }, [state.runId]);
  const rolledBackSteerKeys = useMemo(
    () => new Set(rolledBackSteers[state.runId] ?? []),
    [rolledBackSteers, state.runId]);
  // Planner steer requests whose send was rejected and whose text went back to
  // the composer. Their durable submission must not rebuild the card as a
  // second copy of that draft. Request IDs are unique, so this stays
  // conversation-independent while the page lives.
  const [revertedPlannerSteers, setRevertedPlannerSteers] = useState<ReadonlySet<string>>(() => new Set());
  const planningAbortControllerRef = useRef<AbortController | null>(null);

  // The landing mode is a draft choice, not a saved preference.
  const [planMode, setPlanMode] = useState<PlanMode>("serial");

  const resetSessionMessages = useCallback(() => {
    resetPresentedCardIds();
    setSessionEntries([]);
    setEditingMessage(null);
    setEditPrefillText("");
  }, []);

  const publishing = state.phase === "publishing" || state.phase === "merging";
  const publicationFailed = state.phase === "publication_failed";
  const active = publishing || publicationFailed ||
    Object.values(state.nodes).some((node) => node.status === "running" || node.status === "dirty") ||
    state.executions.some((item) => item.status === "running") ||
    (state.mergers ?? []).some((item) => item.status === "running");
  const liveWorkRef = useRef(false);
  // A Planner turn can outlive its starting snapshot: a tool result must not
  // replace the committed topology if execution resumed while it streamed.
  liveWorkRef.current = active || state.phase === "running";
  // A recovered Planner turn must not lock the composer: the user may still
  // steer the live process or send a follow-up once the turn settles.
  const navigationPending = loadingRunId !== null && loadingRunId !== state.runId;
  // Navigation pending already locks the retained workbench via `inert`, so do
  // not toggle `locked` during a conversation switch (which briefly dims the
  // composer and buttons to their disabled opacity and causes a visible flash).
  const locked = busy || repositoryBlocked;
  const persistedRunningPlanning = state.planning?.status === "running";
  const backendPlanning = state.phase === "planning" || persistedRunningPlanning;
  const isAgentWorking = active || isPlanning || backendPlanning;

  const [routeHint, setRouteType] = useState<PlanRouteType>("undecided");
  const { recoveredPlanning, detachPlanningRecovery } = useStartupPlannerRecovery({
    state, snapshots, recovery: planningRecovery, repository: config.repository, ready: isInitialViewReady, busy, isPlanning,
    onSelect(snapshot, switched) {
      if (switched) setSelected("");
      setGoal(snapshot.graph.originalGoal);
      setRouteType(deduceRouteType(snapshot));
      recordRunToWorkspace(snapshot.runId, config.repository);
    },
    onDiscover(summary) {
      const goal = summary.goal;
      if (goal) setGoal(previous => previous || goal);
      if (summary.planType && summary.planType !== "undecided") setRouteType(summary.planType);
    },
    onAttach(summary) {
      setError("");
      if (summary.runId && summary.runId !== state.runId) setSelected("");
    },
  });
  const effectiveMessages = useMemo<ChatMessage[]>(() => {
    if (sessionEntries.length > 0) return sessionEntries;
    const initialGoal = state.graph.originalGoal || goal || state.planning?.goal || recoveredPlanning?.goal || (state.runId ? runLabels[state.runId] : "");
    if (initialGoal) {
      return [
        {
          id: "msg-initial-goal",
          parentId: null,
          role: "user",
          text: initialGoal,
        },
      ];
    }
    return [];
  }, [sessionEntries, state.graph.originalGoal, goal, state.planning?.goal, recoveredPlanning?.goal, state.runId, runLabels]);

  // A polled/restored snapshot can establish the route without an SSE routed
  // event. Do not leave the workbench stuck on the local initial hint.
  const routeType = routeHint === "undecided" ? deduceRouteType(state) : routeHint;

  // 开始编辑消息
  const handleStartEditMessage = useCallback((msg: ChatMessage) => {
    setEditingMessage(msg);
    // 剥离可能存在的 [@node] 格式前缀与附件块以便用户编辑纯指令
    const parsed = parseMessageAttachmentsAndText(msg.text, msg.files, msg.images);
    const cleanText = parsed.cleanText.replace(/^\[@[^\]]+\]\s*/, "");
    setEditPrefillText(cleanText);
  }, []);

  const handleCancelEditMessage = useCallback(() => {
    setEditingMessage(null);
    setEditPrefillText("");
  }, []);

  const [plannerStream, setPlannerStream, queuePlannerStream] = useFrameBatchedState(initialPlannerStream);
  // Initial live planning carries its provisional Run identity.
  const transcriptRunId = state.runId || plannerStream.runId || recoveredPlanning?.runId || failedPlanning?.runId || state.planning?.runId || "";
  useConversationTranscriptCache(transcriptRunId);
  useSnapshotPolling(snapshots, allRunIds, state.runId, state.phase, hasActiveExecutions,
    // While a live Planner SSE stream owns this Run's draft topology, durable
    // snapshot polls must not clobber the incrementally assembled graph.
    isPlanning && plannerStream.runId && !plannerStream.runId.startsWith("pending-") ? plannerStream.runId : "",
    isBootstrapReady,
    activeWorkingRunIds, completionNotifications);

  const setComposerSnapshot = (snapshot: Snapshot) => snapshots.commit(snapshot, { holdDraft: !!planningAbortControllerRef.current });
  const commitOperationSnapshot = (snapshot: Snapshot, generation: number, composerMutation = false) => {
    const ownsView = generation === foregroundGeneration.current && !snapshots.isDeleted(snapshot.runId) &&
      snapshotBelongsToWorkspace(snapshot, config.repository);
    const published = snapshots.commit(snapshot, { view: ownsView ? "select" : "background", holdDraft: composerMutation && !!planningAbortControllerRef.current });
    if (published && snapshot.runId && snapshot.config?.repository) recordRunToWorkspace(snapshot.runId, snapshot.config.repository);
    return { ownsView, published };
  };
  const applyForegroundSnapshot = (snapshot: Snapshot, generation: number, composerMutation = false) => {
    const { ownsView, published } = commitOperationSnapshot(snapshot, generation, composerMutation);
    return ownsView && published;
  };

  const acceptConversationSnapshot = (snapshot: Snapshot, runId: string, generation: number) => {
    if (snapshot.runId !== runId) throw new Error(t("执行记录与请求不匹配"));
    return commitOperationSnapshot(snapshot, generation).ownsView;
  };
  const resumeAcceptedConversation = async (receipt: Snapshot, generation: number) => {
    const runId = receipt.runId;
    const stillPaused = () => generation === foregroundGeneration.current &&
      snapshots.getView().runId === runId && snapshots.getView().paused;
    if (!receipt.paused || !stillPaused()) return receipt;
    try {
      const resumed = await runtimeService.control("resume_after_intervention", { runId });
      if (acceptConversationSnapshot(resumed, runId, generation)) setPendingResume(null);
      return resumed;
    } catch (error) {
      if (stillPaused()) {
        const message = t("消息已保存，但尚未恢复执行：{0}", localizeError(error instanceof Error ? error.message : String(error)));
        setPendingResume({ runId, generation, error: message });
        setError(message);
      }
      return receipt;
    }
  };

  const run = async (work: () => Promise<boolean | void>, { acceptWhenDetached = false } = {}): Promise<boolean> => {
    const generation = foregroundGeneration.current;
    busyOperations.current += 1;
    setBusy(true);
    setError("");
    try {
      const result = await work();
      return (acceptWhenDetached || generation === foregroundGeneration.current) && result !== false;
    } catch (err) {
      if (generation === foregroundGeneration.current) {
        setError(err instanceof Error ? err.message : typeof err === "string" ? err : JSON.stringify(err));
      }
      return false;
    } finally {
      if (generation === foregroundGeneration.current) {
        busyOperations.current -= 1;
        setBusy(busyOperations.current > 0);
      }
    }
  };

  const control = (action: string, extra: Record<string, unknown> = {}) => run(async () => {
    const generation = foregroundGeneration.current;
    const startsWork = ["approve", "resume", "resume_node", "retry_publication"].includes(action) && !!state.runId;
    const workToken = startsWork ? Symbol(action) : null;
    if (workToken) beginLocalWork(workToken, state.runId);
    try {
      if (["approve", "resume", "resume_node", "intervene", "resolve", "retry_publication"].includes(action)) {
        await requireRepository(state.config?.repository || config.repository);
      }
      if (generation !== foregroundGeneration.current) return;
      const isGlobalGraphAction = ["pause", "resume", "approve", "reject", "retry_publication"].includes(action);
      const defaultNode = !isGlobalGraphAction
        ? (selected || (routeType === "serial" && state.graph.nodes.length > 0 ? (state.graph.nodes[0]?.id || "task") : undefined))
        : undefined;
      const targetNode = extra.node !== undefined ? extra.node : defaultNode;
      const payload: Record<string, unknown> = { runId: state.runId, ...extra };
      if (targetNode !== undefined) {
        payload.node = targetNode;
      }
      const snapshot = await runtimeService.control(action, payload);
      if (!applyForegroundSnapshot(snapshot, generation)) return false;
      setModal(null);
    } finally {
      if (workToken) endLocalWork(workToken);
    }
  });

  const handleSendMessage = (
    val: string,
    options?: { mode?: "followUp" | "steer"; interrupt?: boolean; requestId?: string; displayText?: string; rawText?: string; files?: Array<File | FileAttachment>; images?: ImageAttachment[] }
  ): boolean | Promise<boolean> => {
    const text = val.trim();
    if (!text) return false;
    if (repositoryBlocked) {
      setError(repositoryStatus?.error || t("正在确认项目绑定，请稍后重试。"));
      return false;
    }
    const selectedNode = state.graph.nodes.find(item => item.id === selected);
    const mergerNodeName = selectedMergerNode(state.graph, state.mergers, selected, selectedMergerId);
    const targetNodeName = mergerNodeName || selectedNode?.id ||
      (routeType === "serial" ? state.graph.nodes[0]?.id : undefined);
    const selectedMerger = mergerNodeName
      ? ((state.mergers ?? []).find(item => item.id === selectedMergerId && item.node === mergerNodeName)
          ?? (state.mergers ?? []).filter(item => item.node === mergerNodeName).at(-1))
      : undefined;
    // The backend checks the selected node's physical workspace against the
    // pinned publication inputs. A disjoint private node can keep working;
    // publication is not a conversation-wide message lock.
    if ((publishing || publicationFailed) && !selectedNode && selectedMerger?.node !== "merger" && selectedMerger?.status !== "running") {
      setError(t("发布期间不能介入节点，请等待发布结束或处理发布失败。"));
      return false;
    }
    const generation = foregroundGeneration.current;
    const isCurrent = () => generation === foregroundGeneration.current;
    const displayMsg = options?.displayText !== undefined ? options.displayText : text;
    const fileAttachments: FileAttachment[] | undefined = options?.files && options.files.length > 0
      ? options.files.map(f => ({ name: f.name, size: f.size, type: f.type }))
      : undefined;
    const recordMessage = (textToRecord: string, delivery?: ChatMessage["delivery"], executionId?: string, plannerSteer = false) => {
      const id = options?.requestId ?? createUuid();
      const message: ChatMessage = {
        id: `msg-${id}`, parentId: (sessionEntries.at(-1) || effectiveMessages.at(-1))?.id ?? null,
        role: "user", text: textToRecord, images: options?.images, files: fileAttachments, timestamp: Date.now(),
        runId: state.runId || plannerStream.runId,
        // A Planner steer belongs to the Planner conversation even when a graph
        // node happens to be selected; a node tag would hide it from the
        // pending area and from the Planner history it is sent to.
        node: plannerSteer ? undefined : targetNodeName,
        conversationKind: plannerSteer ? undefined : selectedMerger ? "merger" : "task",
        delivery, executionId, animateAppear: true,
        ...(!plannerSteer ? { steerRequestId: id } : {}),
        ...(plannerSteer ? { plannerSteerId: id, plannerSteerStatus: "submitting" as const } : {}),
      };
      if (delivery === "steered" && executionId) {
        const clean = nodeInstructionText(textToRecord);
        const inlineAccepted = state.events.filter(event => event.type === "steered" && event.execution_id === executionId &&
          nodeInstructionText(event.instruction ?? "") === clean).length;
        message.inlineSteerOrdinal = Math.max(inlineAccepted, ...sessionEntries.filter(entry => entry.delivery === "steered" &&
          entry.executionId === executionId && nodeInstructionText(entry.text) === clean)
          .map(entry => (entry.inlineSteerOrdinal ?? -1) + 1));
        const accepted = state.events.filter(event => event.type === "steered" && event.execution_id === executionId && !event.images?.length &&
          nodeInstructionText(event.instruction ?? "") === clean).length;
        message.steerOrdinal = Math.max(accepted, ...sessionEntries.filter(entry => entry.delivery === "steered" && !entry.images?.length && !entry.files?.length &&
          entry.executionId === executionId && nodeInstructionText(entry.text) === clean)
          .map(entry => (entry.steerOrdinal ?? -1) + 1));
      }
      setSessionEntries(prev => [...(prev.length ? prev : effectiveMessages), message]);
      setEditingMessage(null);
      setEditPrefillText("");
      return message;
    };
    const removeMessage = (message: ChatMessage) => {
      if (message.runId) {
        const cached = messagesByRunRef.current.get(message.runId);
        if (cached) messagesByRunRef.current.set(message.runId, cached.filter(entry => entry.id !== message.id));
      }
      setSessionEntries(prev => prev.filter(entry => entry.id !== message.id));
      setPlannerStream(prev => ({ ...prev, items: prev.items.filter(item => item.id !== message.id) }));
    };
    const submitNodeMessage = (action: "steer" | "intervene" | "continue_merger", message: ChatMessage, executionId?: string, nodeOverride?: string, onAccepted?: (snapshot: Snapshot) => void) => run(async () => {
      const resolvedNode = nodeOverride ?? targetNodeName;
      const nodeStatus = resolvedNode ? state.nodes[resolvedNode]?.status : undefined;
      const startsWork = !!state.runId && (
        action === "continue_merger"
        || (action === "intervene" && !state.paused && (nodeStatus === "completed" || nodeStatus === "failed"))
      );
      const workToken = startsWork ? Symbol(action) : null;
      if (workToken) beginLocalWork(workToken, state.runId);
      try {
        await requireRepository(state.config?.repository || config.repository);
        if (!isCurrent()) { removeMessage(message); return false; }
        const receipt = await runtimeService.control(options?.interrupt && action === "steer" ? "interrupt_steer" : action, {
          runId: state.runId, node: resolvedNode, executionId, instruction: text, images: options?.images,
          requestId: message.steerRequestId,
        });
        noteRunMessage(receipt.runId, receipt.config?.repository || state.config?.repository || config.repository);
        if (!acceptConversationSnapshot(receipt, state.runId, generation)) {
          // The old composer may clear its accepted draft, but only the new
          // foreground owns view callbacks and automatic resume.
          removeMessage(message);
          return true;
        }
        // Passive input must not wake a paused Run. For other instructions,
        // resume is best-effort: failure cannot undo the accepted message.
        const accepted = [...receipt.events].reverse().find(event => event.request_id === message.steerRequestId) ?? receipt.events.at(-1);
        const queuedOnly = accepted?.type === "node_messaged" && accepted.queued;
        const snapshot = queuedOnly ? receipt : await resumeAcceptedConversation(receipt, generation);
        if (isCurrent()) onAccepted?.(snapshot);
        return true;
      } catch (error) {
        removeMessage(message);
        throw error;
      } finally {
        if (workToken) endLocalWork(workToken);
      }
    }, { acceptWhenDetached: true });

    if (selectedMerger) {
      const running = selectedMerger.status === "running";
      // Completed mergers are read-only history; only running or failed mergers accept input.
      if (!running && selectedMerger.status !== "failed") {
        setError(t("merger 已结束，只能查看执行记录"));
        return false;
      }
      // Retain the attachment envelope to match the durable event exactly.
      // EditableUserBubble parses it into text and attachment cards.
      // A continuation starts a new merger execution; attaching the settled id
      // here would temporarily re-parent the previous output under this turn.
      const message = recordMessage(`[@${targetNodeName}] ${text}`, running ? "steered" : undefined, running ? selectedMerger.id : undefined);
      // Follow the continuation execution the runtime just created, so the pane
      // and composer address the live Pi session instead of the settled one.
      return submitNodeMessage(running ? "steer" : "continue_merger", message, selectedMerger.id, selectedMerger.node,
        running ? undefined : (snapshot) => {
          const next = (snapshot.mergers ?? []).filter(item => item.node === selectedMerger.node).at(-1);
          if (next && next.id !== selectedMerger.id) setSelectedMergerId(next.id);
        });
    }
    if (targetNodeName && state.nodes[targetNodeName]?.status === "completed") {
      return submitNodeMessage("intervene", recordMessage(selectedNode ? `[@${targetNodeName}] ${text}` : text));
    }
    const execution = targetNodeName && [...state.executions].reverse()
      .find(item => item.node === targetNodeName && item.status === "running");
    if (execution) {
      const message = recordMessage(`${targetNodeName !== "task" ? `[@${targetNodeName}] ` : ""}${text}`, "steered", execution.id);
      return submitNodeMessage("steer", message, execution.id);
    }
    // A selected waiting node owns its message even while the Planner runs.
    // Never send that node's queued input to the Planner instead.
    if (targetNodeName) {
      return submitNodeMessage("intervene", recordMessage(selectedNode ? `[@${targetNodeName}] ${text}` : text));
    }
    if (isPlanning || backendPlanning || recoveredPlanning?.status === "running") {
      // The viewed Run owns the Planner. A detached stream from an older
      // conversation must never receive this message.
      const planningRunId = state.runId || plannerStream.runId;
      if (!planningRunId || planningRunId.startsWith("pending-")) {
        setError(t("Planner 正在启动，请稍候再追加消息。"));
        return false;
      }
      // Pending steer is presentation state, not a Pi user turn. Inserting it
      // into the stream here would reorder output and close ongoing thinking.
      const message = recordMessage(displayMsg, undefined, undefined, true);
      // A steer the send did not hand to the Planner belongs to the composer:
      // drop the card, keep the failure reason, and remember the request ID so
      // the durable submission cannot render the same instruction a second
      // time beside the draft it was returned to.
      const revertToComposer = (reason: string) => {
        const requestId = message.plannerSteerId;
        removeMessage(message);
        if (requestId) setRevertedPlannerSteers(prev => prev.has(requestId) ? prev : new Set([...prev, requestId]));
        setError(reason);
        return false;
      };
      // A thrown request proves nothing on its own. Only the durable log knows
      // whether the Planner holds this instruction; an unreadable log keeps the
      // card, because preserving an uncertain copy is safer than a second copy
      // that could be sent again.
      const recoverPlannerSteer = async (runId: string, requestId?: string) => {
        if (!requestId) return { recorded: false, status: undefined, error: undefined };
        try {
          const snapshot = await runtimeService.snapshotForRun(runId);
          const events = (snapshot.events ?? []).filter(event => event.request_id === requestId);
          const latest = [...events].reverse().find(event => event.type === "planner_steer_status");
          return {
            recorded: events.some(event => event.type === "planner_steer_submitted"),
            status: latest?.status,
            error: latest?.error,
          };
        } catch {
          return { recorded: true, status: "unknown" as const, error: undefined };
        }
      };
      return run(async () => {
        try {
          const snapshot = await runtimeService.control(options?.interrupt ? "interrupt_steer_planner" : "steer_planner", {
            runId: planningRunId, instruction: text, images: options?.images, requestId: message.plannerSteerId,
          });
          const events = snapshot.events ?? [];
          const submitted = events.some(event => event.type === "planner_steer_submitted" && event.request_id === message.plannerSteerId);
          const latest = [...events].reverse().find(event => event.type === "planner_steer_status" && event.request_id === message.plannerSteerId);
          const status: ChatMessage["plannerSteerStatus"] | undefined = !submitted ? "unknown"
            : latest?.status === "queued" || latest?.status === "accepted" || latest?.status === "consumed" || latest?.status === "handled" || latest?.status === "failed" || latest?.status === "unknown"
              ? latest.status : "submitted";
          const owner = plannerSteerOwner({ recorded: submitted, status });
          if (submitted && owner !== "composer") {
            noteRunMessage(planningRunId, snapshot.config?.repository || state.config?.repository || config.repository);
          }
          // A send the reader left behind is owned by the durable record: the
          // card must not linger as "submitting" in the conversation it left.
          if (!isCurrent()) { removeMessage(message); return false; }
          // A rejected or unrecorded submission never became a Planner turn, so
          // it is still the user's draft rather than a delivered message.
          if (owner === "composer") {
            return revertToComposer(latest?.error
              ? t("提交失败：{0}", localizeError(latest.error))
              : t("Planner 未接收这条消息，请检查后重试。"));
          }
          setSessionEntries(prev => prev.map(entry => entry.id === message.id
            ? { ...entry, plannerSteerStatus: status, plannerSteerError: latest?.error } : entry));
          return true;
        } catch (error) {
          if (!isCurrent()) { removeMessage(message); return false; }
          const failure = error instanceof Error ? error.message : String(error);
          if (/no longer accepting messages|No active Planner/i.test(failure)) {
            removeMessage(message);
            return startPlanGoal(text, options, "graph", planningRunId, false, undefined, true).accepted;
          }
          // The response proves neither delivery nor rejection, so let the
          // durable log decide who owns the instruction: a request the log
          // records stays a card (and is never resent), one it never recorded
          // is still the user's draft.
          const durable = await recoverPlannerSteer(planningRunId, message.plannerSteerId);
          if (!isCurrent()) { removeMessage(message); return false; }
          if (plannerSteerOwner(durable) === "pending") {
            setSessionEntries(prev => prev.map(entry => entry.id === message.id
              ? { ...entry, plannerSteerStatus: "unknown", plannerSteerError: durable.error ?? failure } : entry));
            setError(t("送达状态未知，请检查对话后再重试：{0}", localizeError(durable.error ?? failure)));
            return true;
          }
          return revertToComposer(t("提交失败：{0}", localizeError(durable.error ?? failure)));
        }
      });
    }
    // A persisted compile/Planner Run is still the same conversation even when
    // its graph is empty, undecided, or its previous planning turn failed (for
    // example a conversational answer that created no nodes).
    const isGraphConversation = state.planType !== "serial" && state.planning?.planType !== "serial" && (
      routeType === "graph" || state.planType === "graph" || state.graph.nodes.length > 0 || !!state.planningId || !!state.planning?.planningId
    );
    if (isGraphConversation && state.runId && !state.runId.startsWith("pending-")) {
      return startPlanGoal(text, options, "graph", state.runId).accepted;
    }
    const baseGoal = state.graph.originalGoal || goal;
    const fallbackMode = routeType === "graph" || state.planType === "graph" ? "graph" : undefined;
    return startPlanGoal(baseGoal ? t("{0}\n\n补充规划要求：\n{1}", baseGoal, text) : text, options, fallbackMode).accepted;
  };

  const load = useCallback(async () => {
    setIsInitialViewReady(false);
    const scope = planningRecovery.begin();
    const acceptedAtStart = acceptedSettingsRef.current;
    const since = snapshots.capture();
    const data = await runtimeService.bootstrap().catch(error => {
      if (planningRecovery.current(scope)) throw error;
      return null;
    });
    if (!data) return;
    if (data.dataPath) {
      const cleanDataPath = normalizeWorkspacePath(data.dataPath);
      setDataPath(cleanDataPath);
      writeStorageString(STORAGE_KEYS.dataPath, cleanDataPath);
    }
    if (!planningRecovery.current(scope)) return;
    setSupportsAmbientHooks(data.supportsAmbientHooks === true);
    if (data.envOverrides) setEnvOverrides(data.envOverrides);
    if (data.hostPreflight !== undefined) setHostPreflight(data.hostPreflight ?? null);

    const storedProjects = readStorageJson(STORAGE_KEYS.projects);
    const storedArchivedRuns = readStorageJson(STORAGE_KEYS.archivedRuns) ?? [];
    const storedArchivedRunSet = new Set(storedArchivedRuns);
    const storedPinnedRuns = readStorageJson(STORAGE_KEYS.pinnedRuns) ?? {};

    let activeRepo = "";
    let activeInfo: WorkspaceDirectory | null = null;

    if (storedProjects !== null) {
      const ordered = orderProjects(storedProjects, readStorageJson(STORAGE_KEYS.projectOrder));
      const latestProj = selectWorkspaceProject(ordered, readStorageString(STORAGE_KEYS.lastWorkspace) ?? "");
      setProjects(ordered);
      if (latestProj) {
        activeRepo = latestProj.path;
        activeInfo = { name: latestProj.name, path: latestProj.path };
      }
    } else if (data.repositoryInfo) {
      const info = { ...data.repositoryInfo, path: normalizeWorkspacePath(data.repositoryInfo.path) };
      const item: ProjectItem = {
        id: info.path,
        name: info.name,
        path: info.path,
        branch: "",
        clean: false,
        lastOpened: Date.now(),
      };
      setProjects([item]);
      writeStorageJson(STORAGE_KEYS.projects, [item]);
      activeRepo = info.path;
      activeInfo = info;
    } else if (data.config.repository) {
      // Metadata bootstrap intentionally does no Git discovery. Seed only the
      // configured workspace identity; its status is checked asynchronously.
      activeRepo = normalizeWorkspacePath(data.config.repository);
      const item: ProjectItem = {
        id: activeRepo, path: activeRepo,
        name: activeRepo.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || activeRepo,
        branch: "", clean: false, lastOpened: Date.now(),
      };
      setProjects([item]);
      writeStorageJson(STORAGE_KEYS.projects, [item]);
    } else {
      setProjects([]);
      activeRepo = "";
      activeInfo = null;
    }

    setRepoInfo(activeInfo);
    // Bootstrap owns the defaults for new conversations. A selected conversation
    // applies its own model selection once its snapshot becomes foreground.
    const activeRepository = activeRepo || (activeInfo ? activeInfo.path : "");
    const accepted = acceptedSettingsRef.current !== acceptedAtStart ? acceptedSettingsRef.current : null;
    let nextConfigObj: Config = {
      ...(accepted ?? data.config),
      repository: activeRepository,
      maxFeedback: normalizeMaxFeedback((accepted ?? data.config).maxFeedback),
      maxParallel: normalizeMaxParallel((accepted ?? data.config).maxParallel),
    };
    // A settings save accepted while this bootstrap was in flight wins over the
    // disk snapshot it was based on.
    if (acceptedSettingsRef.current !== acceptedAtStart && acceptedSettingsRef.current) {
      nextConfigObj = {
        ...acceptedSettingsRef.current,
        repository: activeRepository,
        maxFeedback: normalizeMaxFeedback(acceptedSettingsRef.current.maxFeedback),
        maxParallel: normalizeMaxParallel(acceptedSettingsRef.current.maxParallel),
      };
    } else {
      setDefaultSettings({
        ...data.config,
        maxFeedback: normalizeMaxFeedback(data.config.maxFeedback),
        maxParallel: normalizeMaxParallel(data.config.maxParallel),
      });
    }
    setConfig(nextConfigObj);
    setIsBootstrapReady(true);
    // A retry may have overlapped an edit attempt that was rejected only
    // because settings were still loading. Do not leave that stale error up.
    setError(previous => previous === t("正在加载后端设置，请稍后重试；若加载失败，请在侧边栏重试。") ? "" : previous);
    writeStorageJson(STORAGE_KEYS.config, nextConfigObj);

    if (!activeRepo && storedProjects === null) {
      // First launch used to discover the backend cwd during bootstrap. Keep
      // that behavior asynchronous, but do not undo an explicitly empty list.
      void runtimeService.inspectWorkspace().then(detected => {
        if (!detected || !planningRecovery.current(scope)) return;
        const info = { ...detected, path: normalizeWorkspacePath(detected.path) };
        const item: ProjectItem = { ...info, id: info.path, branch: "", clean: false, lastOpened: Date.now() };
        const discoveredConfig = {
          ...(acceptedSettingsRef.current ?? nextConfigObj), repository: info.path,
        };
        // Binding the discovered workspace supersedes operations that began
        // without one (notably an in-flight settings response).
        runNavigation.leave();
        setProjects([item]);
        setRepoInfo(info);
        setConfig(discoveredConfig);
        setDefaultSettings(previous => ({ ...previous, repository: info.path }));
        writeStorageJson(STORAGE_KEYS.projects, [item]);
        writeStorageJson(STORAGE_KEYS.config, discoveredConfig);
        // Like opening a project, discovery selects a view; it must not race
        // an explicit settings save by rewriting backend defaults itself.
      }).catch(() => { });
    }

    let indexedRuns: Record<string, string[]>;
    if (data.conversations) {
      // One lightweight authoritative read replaces N history replays. Empty
      // titles are resolved too; never fetch a snapshot just to label a card.
      const notDeleted = (id: string) => !snapshots.isDeleted(id);
      const unavailable = new Set(data.unavailableConversationIds?.filter(notDeleted));
      const storedOrder = readStorageJson(STORAGE_KEYS.workspaceRunOrder) ?? {};
      const sentAt = readStorageJson(STORAGE_KEYS.runLastSentAt) ?? {};
      const { runs, runOrder, acceptedSummaries, retainedUnavailable } = reconcileWorkspaceConversations(
        data.conversations.filter(item => notDeleted(item.runId)),
        unavailable.size ? readStorageJson(STORAGE_KEYS.workspaceRuns) ?? {} : {},
        unavailable,
        new Set(Object.keys(storedPinnedRuns).filter(id => !storedArchivedRunSet.has(id))),
        storedOrder,
        sentAt,
      );
      runLastSentAtRef.current = Object.fromEntries(Object.entries(sentAt)
        .filter(([id]) => acceptedSummaries.has(id) || unavailable.has(id)));
      if (Object.keys(runLastSentAtRef.current).length !== Object.keys(sentAt).length) {
        writeStorageJson(STORAGE_KEYS.runLastSentAt, runLastSentAtRef.current);
      }
      indexedRuns = runs;
      workspaceRunOrderRef.current = runOrder;
      if (runOrder !== storedOrder) writeStorageJson(STORAGE_KEYS.workspaceRunOrder, runOrder);
      const labels: Record<string, string> = {};
      const modes: Record<string, PlanMode> = {};
      if (retainedUnavailable.length) {
        const cachedLabels = readStorageJson(STORAGE_KEYS.runLabels);
        const cachedModes = readStorageJson(STORAGE_KEYS.runModes);
        for (const id of retainedUnavailable) {
          snapshots.suspend(id);
          labels[id] = cachedLabels?.[id] ?? "";
          const mode = cachedModes?.[id];
          if (mode) modes[id] = mode;
        }
      }
      // Only the summary that established the card's ownership may seed its
      // metadata. Cached hints never supply a phase or start the poller.
      const updatedAt = { ...runLastSentAtRef.current };
      for (const summary of acceptedSummaries.values()) {
        if (!updatedAt[summary.runId] && summary.updatedAt) updatedAt[summary.runId] = summary.updatedAt;
        labels[summary.runId] = truncateRunLabel(summary.title);
        if (summary.planType === "serial" || summary.planType === "graph") modes[summary.runId] = summary.planType;
      }
      snapshots.seedSummaries(acceptedSummaries.values(), since);
      setWorkspaceRuns(indexedRuns);
      setRunUpdatedAt(updatedAt);
      setRunLabels(labels);
      setRunModes(modes);
      writeStorageJson(STORAGE_KEYS.workspaceRuns, indexedRuns);
      writeStorageJson(STORAGE_KEYS.runLabels, labels);
      writeStorageJson(STORAGE_KEYS.runModes, modes);
      const knownIds = new Set([...acceptedSummaries.keys(), ...unavailable]);
      const prunedArchivedRuns = storedArchivedRuns.filter(id => knownIds.has(id));
      if (prunedArchivedRuns.length !== storedArchivedRuns.length) {
        writeStorageJson(STORAGE_KEYS.archivedRuns, prunedArchivedRuns);
      }
      setArchivedRunIds(prunedArchivedRuns);
      const prunedPinnedRuns: Record<string, PinDotColor> = {};
      let pinnedChanged = false;
      for (const [id, color] of Object.entries(storedPinnedRuns)) {
        if (knownIds.has(id) && !storedArchivedRunSet.has(id)) prunedPinnedRuns[id] = color;
        else pinnedChanged = true;
      }
      if (pinnedChanged) {
        writeStorageJson(STORAGE_KEYS.pinnedRuns, prunedPinnedRuns);
      }
      pinnedRunsRef.current = prunedPinnedRuns;
      setPinnedRuns(prunedPinnedRuns);
      setIsSidebarReady(true);
    } else {
      throw new Error("Conversation index is unavailable");
    }

    const currentRuns = (indexedRuns[workspaceKey(activeRepo)] || []).filter(id => !storedArchivedRunSet.has(id));
    const isActivelyRunning = Boolean(
      data.snapshot.runId &&
      data.snapshot.phase === "running" &&
      runHasActiveExecutions(data.snapshot) &&
      activeRepo &&
      snapshotBelongsToWorkspace(data.snapshot, activeRepo) &&
      currentRuns.includes(data.snapshot.runId)
    );
    const isActivelyPlanning = Boolean(
      data.snapshot.runId &&
      (data.snapshot.phase === "planning" || data.snapshot.planning?.status === "running") &&
      activeRepo &&
      snapshotBelongsToWorkspace(data.snapshot, activeRepo)
    );

    if (isActivelyRunning || isActivelyPlanning) {
      const selected = snapshots.selectRead(data.snapshot, since, s => snapshotBelongsToWorkspace(s, activeRepository));
      if (!selected) { setIsInitialViewReady(true); return; }
      setRouteType(deduceRouteType(selected));
      setGoal(selected.graph.originalGoal);
      setSelected("");
      const conversationConfig = snapshotModelConfig(selected, activeRepository);
      if (!accepted && conversationConfig) {
        setConfig(prev => applyModelConfig(prev, conversationConfig));
      }
    } else {
      if (data.snapshot.runId) snapshots.commit(data.snapshot, { since, view: "background" });
      // Opening the UI must not reset or delete another Run's checkout.
      setState(emptySnapshot);
      setRouteType("undecided");
      setGoal("");
      setSelected("");
      resetSessionMessages();
    }

    const targetRepo = activeRepo || data.config.repository || data.repositoryInfo?.path;
    if (targetRepo && isActivelyRunning) {
      void planningRecovery.restore(planningRecovery.begin(targetRepo), data.snapshot);
    }
    setIsInitialViewReady(true);
  }, [planningRecovery]);

  const detachForeground = (repository: string) => {
    const runId = plannerStream.runId || state.runId;
    if (runId && !snapshots.isDeleted(runId) && sessionEntries.length) messagesByRunRef.current.set(runId, sessionEntries);
    runNavigation.leave();
    busyOperations.current = 0;
    setBusy(false);
    const scope = planningRecovery.begin(repository);
    // A detached SSE request continues on the backend, but cannot replace the
    // newly selected view or leave its old busy/planning flags behind.
    planningAbortControllerRef.current = null;
    setIsPlanning(false);
    detachPlanningRecovery();
    setModal(null);
    setConfirmModal(null);
    setRecentlyAddedEdgeIds(new Set());
    setRecentlyAddedNodeNames(new Set());
    pendingToolArgsRef.current.clear();
    return scope;
  };

  const showHome = (repository: string) => {
    resetSessionMessages();
    setState(emptySnapshot);
    setPlannerStream(initialPlannerStream);
    setRouteType("undecided");
    setPlanMode("serial");
    setLandingGoal(loadLandingDraft(repository));
    setGoal("");
    setSelected("");
    setError("");
  };

  const handleOpenProject = () => {
    if (isOpeningProject) return;
    setIsOpeningProject(true);
    return run(async () => {
      try {
        const pending = planningRecovery.capture(config.repository);
        const info = await runtimeService.pickRepository();
        if (!planningRecovery.current(pending)) return;
        if (info) {
          const normalizedPath = normalizeWorkspacePath(info.path);
          const scope = detachForeground(normalizedPath);
          setRepoInfo({ ...info, path: normalizedPath });
          setConfig((prev) => applyModelConfig({ ...prev, repository: normalizedPath }, defaultSettings));
          const item: ProjectItem = {
            id: normalizedPath,
            name: info.name,
            path: normalizedPath,
            branch: "",
            clean: false,
            lastOpened: Date.now(),
          };
          const openedKey = workspaceKey(normalizedPath);
          setProjects((prev) => {
            const next = [item, ...prev.filter((p) => workspaceKey(p.path) !== openedKey)];
            writeStorageJson(STORAGE_KEYS.projects, next);
            const savedOrder = readStorageJson(STORAGE_KEYS.projectOrder);
            if (savedOrder?.length) {
              writeStorageJson(STORAGE_KEYS.projectOrder, next.map(p => workspaceKey(p.path)));
            }
            return next;
          });
          setOpenedProjectSeq((seq) => seq + 1);
          showHome(normalizedPath);
          void planningRecovery.restore(scope, emptySnapshot);
        } else {
          void planningRecovery.restore(pending, state);
        }
      } finally {
        setIsOpeningProject(false);
      }
    });
  };

  const selectProjectIdentity = (proj: ProjectItem) => {
    const key = workspaceKey(proj.path);
    const path = normalizeWorkspacePath(proj.path);
    setConfig(prev => applyModelConfig({ ...prev, repository: path }, defaultSettings));
    setRepoInfo({ name: proj.name, path });
    setProjects(previous => {
      const next = previous.map(project => workspaceKey(project.path) === key
        ? { ...project, lastOpened: Date.now() } : project);
      writeStorageJson(STORAGE_KEYS.projects, next);
      return next;
    });
  };

  const handleSelectProject = (proj: ProjectItem) => {
    if (currentRepoPath === workspaceKey(proj.path)) return;
    const path = normalizeWorkspacePath(proj.path);
    detachForeground(path);
    selectProjectIdentity(proj);
    showHome(path);
  };

  // A renamed or deleted source folder is not a repairable binding. Drop the
  // workspace instead of leaving it selected with a blocked composer; keep its
  // persisted conversations so restoring the same path can recover them.
  const forgetMissingWorkspace = useStableCallback((path: string) => {
    const key = workspaceKey(path);
    if (!key) return;
    const remaining = projects.filter(project => workspaceKey(project.path) !== key);
    if (remaining.length !== projects.length) {
      setProjects(remaining);
      writeStorageJson(STORAGE_KEYS.projects, remaining);
      const savedOrder = readStorageJson(STORAGE_KEYS.projectOrder);
      if (savedOrder && savedOrder.length > 0) {
        writeStorageJson(STORAGE_KEYS.projectOrder, savedOrder.filter(k => workspaceKey(k) !== key));
      }
    }
    // An open folder picker owns the next workspace selection, and bootstrap
    // still owns the initial foreground state. Detaching now would invalidate
    // either operation; the effect runs again once it has settled.
    if (isOpeningProject || !isBootstrapReady) return;
    if (workspaceKey(config.repository) !== key) return;
    const nextProject = [...remaining].filter(project => !project.archived).sort((a, b) => (b.lastOpened || 0) - (a.lastOpened || 0))[0];
    const nextRepository = nextProject ? normalizeWorkspacePath(nextProject.path) : "";
    detachForeground("");
    setConfig(prev => {
      const next = applyModelConfig({ ...prev, repository: nextRepository }, defaultSettings);
      writeStorageJson(STORAGE_KEYS.config, next);
      return next;
    });
    setRepoInfo(null);
    showHome(nextRepository);
  });

  useEffect(() => {
    if (!config.repository || !repositoryStatus || repositoryStatus.valid || repositoryStatus.missing !== true) return;
    forgetMissingWorkspace(config.repository);
  }, [config.repository, forgetMissingWorkspace, isBootstrapReady, isOpeningProject, repositoryStatus]);

  const handleRemoveWorkspaceConfirm = (project: ProjectItem) => {
    setConfirmModal({
      title: t("移除项目"),
      message: t("确定从项目列表中移除「{0}」吗？", project.name),
      detail: t("路径: {0}\n将删除此项目的所有会话日志及缓存，不会删除源项目文件。", project.path),
      confirmText: t("移除项目"),
      danger: true,
      onConfirm: () => run(async () => {
        const pathToRemove = project.path;
        const key = workspaceKey(pathToRemove);
        const generation = foregroundGeneration.current;
        const indexedIds = workspaceRuns[key] || [];
        if (indexedIds.some(id => id.startsWith("pending-"))) {
          throw new Error(t("项目仍有正在进行的任务，请先停止并等待结束。"));
        }
        // Do not remove browser indexes until the backend commits the entire
        // workspace deletion. Local hints may be stale; only the returned IDs
        // are known to be deleted (including ones absent from this browser).
        const deletedIds = new Set(await runtimeService.deleteWorkspace(pathToRemove));
        deletedIds.forEach(id => {
          runNavigation.cancel(id);
          snapshots.remove(id);
          messagesByRunRef.current.delete(id);
          composerDraftsRef.current.delete(id);
        });
        clearLandingDraft(pathToRemove);
        landingComposerDraftsRef.current.clearAttachment(landingDraftKey(pathToRemove));
        for (const mode of ['serial', 'graph']) {
          const drafts = landingComposerDraftsRef.current.extensionDraftIds;
          const draftKey = ComposerDrafts.extensionKey(landingDraftKey(pathToRemove), mode);
          const instance = drafts.get(draftKey);
          drafts.delete(draftKey);
          if (instance) void runtimeService.extensionCommand({ operation: 'release', repository: pathToRemove, instance }).catch(() => {});
        }
        workspaceTerminals.closeTerminalForPath(pathToRemove);
        setRunCardKeys((prev) => Object.fromEntries(Object.entries(prev).filter(([id]) => !deletedIds.has(id))));
        setProjects(prev => {
          const remaining = prev.filter(p => workspaceKey(p.path) !== key);
          writeStorageJson(STORAGE_KEYS.projects, remaining);
          const savedOrder = readStorageJson(STORAGE_KEYS.projectOrder);
          if (savedOrder && savedOrder.length > 0) {
            writeStorageJson(STORAGE_KEYS.projectOrder, savedOrder.filter(k => workspaceKey(k) !== key));
          }
          return remaining;
        });
        setWorkspaceRuns((prev) => {
          const next = removeWorkspaceRuns(prev, deletedIds, key);
          if (next !== prev) writeStorageJson(STORAGE_KEYS.workspaceRuns, next);
          return next;
        });
        const nextRunOrder = removeWorkspaceRuns(workspaceRunOrderRef.current, deletedIds, key);
        if (nextRunOrder !== workspaceRunOrderRef.current) {
          workspaceRunOrderRef.current = nextRunOrder;
          writeStorageJson(STORAGE_KEYS.workspaceRunOrder, nextRunOrder);
        }
        const forgetLabels = (prev: Record<string, string>) => Object.fromEntries(Object.entries(prev).filter(([id]) => !deletedIds.has(id)));
        setRunLabels(prev => {
          const next = forgetLabels(prev);
          writeStorageJson(STORAGE_KEYS.runLabels, next);
          return next;
        });
        setRunModes(prev => {
          const next = Object.fromEntries(Object.entries(prev).filter(([id]) => !deletedIds.has(id)));
          writeStorageJson(STORAGE_KEYS.runModes, next);
          return next;
        });
        setArchivedRunIds(prev => {
          const next = prev.filter(id => !deletedIds.has(id));
          if (next.length !== prev.length) writeStorageJson(STORAGE_KEYS.archivedRuns, next);
          return next;
        });
        setPinnedRuns(prev => {
          const next = Object.fromEntries(Object.entries(prev).filter(([id]) => !deletedIds.has(id)));
          if (Object.keys(next).length !== Object.keys(prev).length) {
            pinnedRunsRef.current = next;
            writeStorageJson(STORAGE_KEYS.pinnedRuns, next);
          }
          return next;
        });

        if (generation === foregroundGeneration.current && workspaceKey(config.repository) === key) {
          detachForeground("");
          setConfig((prev) => {
            const next = applyModelConfig({ ...prev, repository: "" }, defaultSettings);
            writeStorageJson(STORAGE_KEYS.config, next);
            return next;
          });
          setRepoInfo(null);
          showHome("");
        }
      }),
    });
  };

  // Shared by successful deletion and reads proving that a cached card is stale.
  const forgetDeletedRun = (runIdToDelete: string) => {
    runNavigation.cancel(runIdToDelete);
    snapshots.remove(runIdToDelete);
    invalidateTranscriptCaches(runIdToDelete);
    setRunCardKeys((prev) => {
      if (!(runIdToDelete in prev)) return prev;
      const copy = { ...prev };
      delete copy[runIdToDelete];
      return copy;
    });
    const deletedIds = new Set([runIdToDelete]);
    setWorkspaceRuns((prev) => {
      const next = removeWorkspaceRuns(prev, deletedIds);
      if (next !== prev) writeStorageJson(STORAGE_KEYS.workspaceRuns, next);
      return next;
    });
    setRunLabels((prev) => {
      const copy = { ...prev };
      delete copy[runIdToDelete];
      writeStorageJson(STORAGE_KEYS.runLabels, copy);
      return copy;
    });
    setRunModes((prev) => {
      if (!prev[runIdToDelete]) return prev;
      const copy = { ...prev };
      delete copy[runIdToDelete];
      writeStorageJson(STORAGE_KEYS.runModes, copy);
      return copy;
    });
    setArchivedRunIds((prev) => {
      if (!prev.includes(runIdToDelete)) return prev;
      const next = prev.filter((id) => id !== runIdToDelete);
      writeStorageJson(STORAGE_KEYS.archivedRuns, next);
      return next;
    });
    setPinnedRuns((prev) => {
      if (!(runIdToDelete in prev)) return prev;
      const next = { ...prev };
      delete next[runIdToDelete];
      pinnedRunsRef.current = next;
      writeStorageJson(STORAGE_KEYS.pinnedRuns, next);
      return next;
    });
    const nextRunOrder = removeWorkspaceRuns(workspaceRunOrderRef.current, deletedIds);
    if (nextRunOrder !== workspaceRunOrderRef.current) {
      workspaceRunOrderRef.current = nextRunOrder;
      writeStorageJson(STORAGE_KEYS.workspaceRunOrder, nextRunOrder);
    }
    messagesByRunRef.current.delete(runIdToDelete);
    composerDraftsRef.current.delete(runIdToDelete);
  };

  const handleArchiveProject = (project: ProjectItem) => {
    const key = workspaceKey(project.path);
    const nextProjects = projects.map((p) =>
      workspaceKey(p.path) === key ? { ...p, archived: true } : p
    );
    setProjects(nextProjects);
    writeStorageJson(STORAGE_KEYS.projects, nextProjects);
    if (workspaceKey(config.repository) === key) {
      const nextProject = nextProjects
        .filter((p) => !p.archived)
        .sort((a, b) => (b.lastOpened || 0) - (a.lastOpened || 0))[0];
      if (nextProject) {
        void handleSelectProject(nextProject);
      } else {
        detachForeground("");
        setConfig((prev) => {
          const next = applyModelConfig({ ...prev, repository: "" }, defaultSettings);
          writeStorageJson(STORAGE_KEYS.config, next);
          return next;
        });
        setRepoInfo(null);
        showHome("");
      }
    }
  };

  const handleUnarchiveProject = (project: ProjectItem) => {
    const key = workspaceKey(project.path);
    let restored: ProjectItem | null = null;
    const nextProjects = projects.map((p) => {
      if (workspaceKey(p.path) !== key) return p;
      const { archived: _archived, ...rest } = p;
      restored = rest;
      return rest;
    });
    setProjects(nextProjects);
    writeStorageJson(STORAGE_KEYS.projects, nextProjects);
    if (!config.repository && restored) {
      void handleSelectProject(restored);
    }
  };

  const handleArchiveRun = (runId: string) => {
    if (!runId || runId.startsWith("pending-")) return;
    setArchivedRunIds((prev) => {
      if (prev.includes(runId)) return prev;
      const next = [runId, ...prev];
      writeStorageJson(STORAGE_KEYS.archivedRuns, next);
      return next;
    });
    if (runId in pinnedRunsRef.current) {
      const nextPinned = { ...pinnedRunsRef.current };
      delete nextPinned[runId];
      pinnedRunsRef.current = nextPinned;
      setPinnedRuns(nextPinned);
      writeStorageJson(STORAGE_KEYS.pinnedRuns, nextPinned);
      const remainingPinned = new Set(Object.keys(nextPinned));
      setWorkspaceRuns((prev) => {
        const updated = unpinRunInWorkspace(prev, runId, config.repository, remainingPinned);
        if (updated === prev) return prev;
        writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
        const owner = Object.entries(updated).find(([, ids]) => ids.includes(runId))?.[0] ?? workspaceKey(config.repository);
        if (owner && updated[owner]) syncWorkspaceRunOrder(owner, updated[owner]);
        return updated;
      });
    }
    if (state.runId === runId || loadingRunId === runId || plannerStream.runId === runId) {
      handleNewConversation();
    }
  };

  const handleUnarchiveRun = (runId: string) => {
    if (!runId) return;
    setArchivedRunIds((prev) => {
      if (!prev.includes(runId)) return prev;
      const next = prev.filter((id) => id !== runId);
      writeStorageJson(STORAGE_KEYS.archivedRuns, next);
      return next;
    });
  };

  const handlePinRun = (runId: string, color: PinDotColor) => {
    if (!runId || runId.startsWith("pending-") || snapshots.isDeleted(runId) ||
        archivedRunIdSet.has(runId) || !runs.includes(runId)) return;
    const wasPinned = runId in pinnedRunsRef.current;
    const nextPinned: Record<string, PinDotColor> = { ...pinnedRunsRef.current, [runId]: color };
    pinnedRunsRef.current = nextPinned;
    setPinnedRuns(nextPinned);
    writeStorageJson(STORAGE_KEYS.pinnedRuns, nextPinned);
    if (!wasPinned) {
      const pinnedSet = new Set(Object.keys(nextPinned));
      setWorkspaceRuns((prev) => {
        const updated = pinRunInWorkspace(prev, runId, config.repository, pinnedSet);
        const owner = Object.entries(updated).find(([, ids]) => ids.includes(runId))?.[0] ?? workspaceKey(config.repository);
        if (owner && updated[owner]) syncWorkspaceRunOrder(owner, updated[owner], true);
        if (updated === prev) return prev;
        writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
        return updated;
      });
    }
  };

  const handleUnpinRun = (runId: string) => {
    if (!runId || !(runId in pinnedRunsRef.current)) return;
    const nextPinned = { ...pinnedRunsRef.current };
    delete nextPinned[runId];
    pinnedRunsRef.current = nextPinned;
    setPinnedRuns(nextPinned);
    writeStorageJson(STORAGE_KEYS.pinnedRuns, nextPinned);
    const remainingPinned = new Set(Object.keys(nextPinned));
    setWorkspaceRuns((prev) => {
      const updated = unpinRunInWorkspace(prev, runId, config.repository, remainingPinned);
      const owner = Object.entries(updated).find(([, ids]) => ids.includes(runId))?.[0] ?? workspaceKey(config.repository);
      if (owner && updated[owner]) syncWorkspaceRunOrder(owner, updated[owner], true);
      if (updated === prev) return prev;
      writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
      return updated;
    });
  };

  const handleReorderRuns = (visibleRunIds: string[], fromIndex: number, toIndex: number) => {
    const owner = currentRepoPath;
    if (!owner || fromIndex === toIndex) return;
    const pinnedSet = new Set(Object.keys(pinnedRunsRef.current));
    setWorkspaceRuns((prev) => {
      const updated = reorderRunsInWorkspace(prev, owner, visibleRunIds, fromIndex, toIndex, pinnedSet);
      if (updated === prev) return prev;
      writeStorageJson(STORAGE_KEYS.workspaceRuns, updated);
      if (updated[owner]) syncWorkspaceRunOrder(owner, updated[owner], true);
      return updated;
    });
  };

  const handleReorderProjects = (visibleProjectPaths: string[], fromIndex: number, toIndex: number) => {
    if (fromIndex === toIndex) return;
    const visibleKeys = visibleProjectPaths.map(path => workspaceKey(path));
    setProjects((prev) => {
      const next = reorderSubset(prev, visibleKeys, fromIndex, toIndex, p => workspaceKey(p.path));
      if (next.length === prev.length && next.every((item, idx) => item === prev[idx])) return prev;
      writeStorageJson(STORAGE_KEYS.projects, next);
      writeStorageJson(STORAGE_KEYS.projectOrder, next.map(p => workspaceKey(p.path)));
      return next;
    });
  };

  const restoreConversationEntries = (id: string) => {
    setSessionEntries(messagesByRunRef.current.get(id) ?? []);
    setEditingMessage(null);
    setEditPrefillText("");
  };

  const showSelectedRun = (snapshot: Snapshot, switched: boolean, project?: ProjectItem) => {
    // The read, including a notification's workspace lookup, succeeded. Only
    // now change workspace; do not bounce through Home or issue a second read.
    if (project) {
      selectProjectIdentity(project);
      resetPresentedCardIds();
    }
    setConfig(prev => applyModelConfig(prev, snapshotModelConfig(snapshot, prev.repository) ?? defaultSettings));
    setRouteType(deduceRouteType(snapshot));
    setGoal(snapshot.graph.originalGoal || runLabels[snapshot.runId] || "");
    if (switched || project) {
      setPlannerStream(initialPlannerStream);
      restoreConversationEntries(snapshot.runId);
    }
    setSelected("");
    setError("");
  };

  const handleDeleteRuns = (ids: string[]) => run(async () => {
    const generation = foregroundGeneration.current;
    const selected = new Set(ids);
    // Delete the viewed run last so a failure on an earlier card leaves the reader in place.
    const current = snapshots.getView().runId;
    const ordered = [...selected].sort((a, b) => Number(a === current) - Number(b === current));
    for (const runIdToDelete of ordered) {
      await runtimeService.deleteRun(runIdToDelete);
      const viewed = snapshots.getView().runId === runIdToDelete;
      forgetDeletedRun(runIdToDelete);
      if (!viewed || generation !== foregroundGeneration.current) continue;
      showHome(config.repository);
      setConfig(prev => applyModelConfig(prev, defaultSettings));
      // Removing the retained view must not replace a reader's outstanding
      // explicit selection with an automatic post-delete selection.
      if (runNavigation.pendingId !== null) continue;
      const scope = detachForeground(config.repository);
      const nextId = !archivedRunIdSet.has(runIdToDelete) && runs.find(id => !selected.has(id) && !archivedRunIdSet.has(id));
      if (nextId) await runNavigation.open(nextId, {
        repository: config.repository,
        stillRelevant: () => planningRecovery.current(scope),
        onError: setError,
        onSelect(snapshot, switched) {
          showSelectedRun(snapshot, switched);
          void planningRecovery.restore(scope, snapshot);
        },
      });
    }
  });

  const handleDeleteRunConfirm = (runId: string) => {
    if (runId.startsWith("pending-")) {
      setError(t("对话正在创建，请稍后再删除。"));
      return;
    }
    const shortId = runId.slice(0, 8);
    setConfirmModal({
      title: t("删除对话"),
      message: t("确定删除对话「{0}」吗？", shortId),
      detail: t("对话 ID: {0}\n删除后该对话的记录与本地事件日志将被彻底清除", runId),
      confirmText: t("删除对话"),
      danger: true,
      onConfirm: () => handleDeleteRuns([runId]),
    });
  };

  const handleBatchDeleteConfirm = (ids: string[], confirmed: () => void) => {
    if (!ids.length || ids.some(id => id.startsWith("pending-") || !runs.includes(id))) return;
    setConfirmModal({
      title: t("确定删除选中的 {0} 个对话？", ids.length),
      message: t("对话记录和本地事件日志将被永久删除，无法撤销。"),
      confirmText: t("删除对话"), danger: true,
      onConfirm: () => { confirmed(); void handleDeleteRuns(ids); },
    });
  };

  // A new conversation is only a view change. The backend may still be
  // executing the previous Run; never reset or terminate it from this button.
  const handleNewConversation = () => {
    beginNewConversation();
    detachForeground(config.repository);
    setConfig(prev => applyModelConfig(prev, defaultSettings));
    showHome(config.repository);
  };

  const {
    handleOpenSettings,
    handleCloseSettings,
    handleSaveConfig,
    saveComposerModels,
  } = useConfigPersistence({
    config,
    setConfig,
    defaultSettings,
    setDefaultSettings,
    acceptedSettingsRef,
    isBootstrapReady,
    setIsBootstrapReady,
    stateRunId: state.runId,
    displayedRunIdRef,
    foregroundGeneration,
    navigationPending: loadingRunId !== null,
    detachForeground,
    setComposerSnapshot,
    snapshotModelConfig,
    setDataPath,
    setEnvOverrides,
    setModal,
    setError,
  });

  const renameComposerConversation = async (runId: string, title: string) => {
    if (!isBootstrapReady) throw new Error(t("正在加载后端设置，请稍后重试；若加载失败，请在侧边栏重试。"));
    const generation = foregroundGeneration.current;
    if (!runId || runId !== state.runId || displayedRunIdRef.current !== state.runId) throw new Error(t("会话已切换，请重试。"));
    const snapshot = await runtimeService.composerRename({ runId, title });
    if (generation !== foregroundGeneration.current || displayedRunIdRef.current !== runId) return;
    setComposerSnapshot(snapshot);
  };

  const save = (graph: Graph) => run(async () => {
    const generation = foregroundGeneration.current;
    // An unapproved/rejected graph is still the same conversation. Pass its
    // identity so the backend edits that draft rather than creating a Run.
    const draftRunId = state.runId && !state.approved &&
      (state.phase === "rejected" || state.phase === "awaiting_approval"
        || (state.phase === "completed" && state.graph.nodes.length === 0)) && routeType === "graph"
      ? state.runId : undefined;
    const snapshot = await runtimeService.saveGraph(graph, config, draftRunId);
    if (!applyForegroundSnapshot(snapshot, generation)) return false;
    const deduced = deduceRouteType(snapshot);
    setRouteType(deduced);
    setGoal(graph.originalGoal);
    setModal(null);
    if (draftRunId && snapshot.runId === draftRunId) {
      setRunLabels((prev) => {
        const updated = { ...prev, [draftRunId]: truncateRunLabel(graph.originalGoal || "") };
        writeStorageJson(STORAGE_KEYS.runLabels, updated);
        return updated;
      });
    }
    setSelected("");
  });

  const updateUnstartedNodeTask = (
    runId: string,
    node: string,
    oldTask: string,
    task: string,
  ) => run(async () => {
    if (!runId || state.runId !== runId) return false;
    const generation = foregroundGeneration.current;
    const snapshot = await runtimeService.updateUnstartedNodeTask(runId, node, oldTask, task);
    return applyForegroundSnapshot(snapshot, generation);
  });

  const addManualNode = (runId: string, request: ManualNodeRequest) => run(async () => {
    if (!runId || state.runId !== runId) return false;
    const generation = foregroundGeneration.current;
    const snapshot = await runtimeService.addManualNode(runId, request);
    return applyForegroundSnapshot(snapshot, generation);
  });

  const { startPlanGoal, handlePlanGoal, continuePlanner } = usePlannerLifecycle({
    state, config, routeType, planMode, landingGoal, goal, effectiveMessages, sessionEntries,
    isBootstrapReady, isPlanning, active, completionNotifications, repositoryStatus, envOverrides,
    recoveredPlanning, failedPlanning, snapshots, planningRecovery,
    planningAbortControllerRef, liveWorkRef, foregroundGeneration,
    messagesByRunRef, pendingToolArgsRef, landingComposerDraftsRef,
    setState, setPlannerStream, queuePlannerStream, setIsPlanning, setGoal, setLandingGoal,
    setRouteType, setSelected, setError, setModal, setSessionEntries, setEditingMessage,
    setEditPrefillText, setRunLabels, setRunModes, setRecentlyAddedNodeNames,
    setRecentlyAddedEdgeIds, beginLocalWork, endLocalWork, recordRunToWorkspace, noteRunMessage,
    replaceProvisionalRunId, removeProvisionalRunId, applyForegroundSnapshot,
    requireRepository, run, cancelNavigation: runNavigation.cancel,
  });

  const { handleEditMessageSubmit, handleSwitchMessageVersion, retryPlannerReplacement } = useConversationEdits({
    state, routeType, selected, selectedMergerId, setSelectedMergerId, sessionEntries, effectiveMessages,
    setSessionEntries, setGoal, setError, cancelEdit: handleCancelEditMessage, startPlanGoal, run,
    requireRepository, repository: config.repository, repositoryBlocked, repositoryError: repositoryStatus?.error,
    isBootstrapReady, plannerRunning: isPlanning || backendPlanning || recoveredPlanning?.status === "running",
    active: active || isPlanning || backendPlanning, foregroundGeneration, acceptConversationSnapshot, resumeAcceptedConversation,
  });

  const initialize = useCallback(async () => {
    setError("");
    // Fetch the Provider catalog while startup bootstrap/foreground restore runs,
    // so the first Settings open can render settled provider state instead of
    // changing the configured-credentials section after the modal appears.
    void providerAuth.catalog().catch(() => {});
    try {
      await load();
    } catch (err) {
      setError(err instanceof DesktopBackendError ? err.message : String(err));
    } finally {
      setIsSidebarReady(true);
    }
  }, [load]);
  useEffect(() => { void initialize(); }, [initialize]);

  const retryDesktopBackend = useCallback(async () => {
    setError("");
    if (!isBootstrapReady) {
      // Publish "connecting" immediately so the error banner clears while the
      // shared readiness attempt is in flight for initialize() and catalog().
      void resolveBackendBaseUrl({ forceRefresh: true }).catch(() => {});
      await initialize();
      return;
    }
    try {
      await resolveBackendBaseUrl({ forceRefresh: true });
      enableRuntimeEvents();
    } catch (err) {
      setError(err instanceof DesktopBackendError ? err.message : String(err));
    }
  }, [initialize, isBootstrapReady]);

  const recheckHostPreflight = useCallback(async () => {
    setRecheckingHostPreflight(true);
    try {
      const next = await runtimeService.hostPreflight();
      setHostPreflight(next);
    } catch (err) {
      setError(err instanceof DesktopBackendError ? err.message : String(err));
    } finally {
      setRecheckingHostPreflight(false);
    }
  }, []);

  const handleRetryGitBootstrap = useCallback(async () => {
    const next = await retryGitBootstrap();
    if (next) {
      setGitBootstrap(next);
    }
  }, []);

  useEffect(() => {
    if (!desktopBackend.isDesktop || !hostPreflight || hostPreflight.gitAvailable) {
      setGitBootstrap(null);
      return;
    }
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const poll = async () => {
      const status = await getGitBootstrapStatus();
      if (cancelled || !status) return;
      setGitBootstrap(status);
      if (status.phase === "ready") {
        await recheckHostPreflight();
        return;
      }
      if (status.phase === "downloading") {
        timer = setTimeout(() => {
          void poll();
        }, 1500);
      }
    };
    void poll();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [desktopBackend.isDesktop, hostPreflight?.gitAvailable, recheckHostPreflight]);

  useEffect(() => {
    // Only an actual serial route may auto-start. A manually edited Graph IR
    // with a single node named "task" must still wait for explicit approval.
    if (state.planType === "serial" && routeType === "serial" && state.phase === "awaiting_approval" && !busy && !repositoryBlocked) {
      control("approve");
    }
  }, [routeType, state.planType, state.phase, busy, repositoryBlocked]);

  const handleInterrupt = useCallback(async (targetNode?: string, executionId?: string, kind?: "node" | "merger") => {
    const generation = foregroundGeneration.current;
    if (!targetNode && planningAbortControllerRef.current) {
      planningAbortControllerRef.current.abort();
      planningAbortControllerRef.current = null;
    }
    try {
      // Prefer a durable identity when the provisional conversation has already
      // received one, so Stop can still address the intended Planner when more
      // than one Planner is running.
      const runId = [state.runId, plannerStream.runId]
        .find(id => id && !id.startsWith("pending-")) || state.runId || plannerStream.runId;
      const stoppingPlanner = !targetNode && routeType !== "serial" && (isPlanning || backendPlanning);
      // An initial Planner turn publishes its Run identity before the browser
      // sees it. The provisional id cannot address that service, so let the
      // backend pick the active Planner instead of failing the Stop lookup.
      const payload: Record<string, unknown> = runId && !(stoppingPlanner && runId.startsWith("pending-"))
        ? { runId }
        : {};
      if (targetNode) {
        payload.node = targetNode;
        if (executionId) payload.executionId = executionId;
      }
      // The Planner conversation owns only its planning turn. Stopping a node
      // conversation still interrupts that node; a run-wide pause remains the
      // topology control. Durable/live recovery can report the Planner without
      // the local stream flag, so include both sources.
      const action = kind === "merger" ? "stop_merger" : stoppingPlanner ? "stop_planner" : "stop";
      const stoppedSnapshot = await runtimeService.control(action, payload);
      if (stoppedSnapshot?.runId) {
        snapshots.commit(stoppedSnapshot, { holdDraft: !!planningAbortControllerRef.current });
      }
    } catch (e) {
      if (generation === foregroundGeneration.current) console.warn("Stop command failed:", e);
    }
    if (generation !== foregroundGeneration.current) return;
    if (!targetNode && isPlanning) {
      setIsPlanning(false);
      setPlannerStream(stopPlannerStream);
    }
  }, [backendPlanning, isPlanning, routeType, state.runId, plannerStream.runId, snapshots]);

  const { nodes, edges } = useGraphElements(
    state,
    selected,
    recentlyAddedEdgeIds,
    selectedMergerId,
    activity,
    recentlyAddedNodeNames,
  );

  // Change the view identity only when the target snapshot is accepted, not
  // when navigation begins. Otherwise the old Conversation remounts and flashes
  // while its replacement's metadata is still in flight.
  if (workbenchIdentityRef.current.runId !== state.runId) {
    workbenchIdentityRef.current = { runId: state.runId, key: state.runId ? `workbench:${state.runId}` : "initial" };
  }

  const draftConversationKey = state.runId || JSON.stringify([workspaceKey(config.repository), "unbound"]);
  let composerDrafts = composerDraftsRef.current.get(draftConversationKey);
  if (!composerDrafts) {
    composerDrafts = new ComposerDrafts();
    composerDraftsRef.current.set(draftConversationKey, composerDrafts);
  }

  const isLandingView = !state.runId && state.graph.nodes.length === 0 &&
    !isPlanning &&
    !recoveredPlanning &&
    !failedPlanning &&
    state.phase !== "planning_failed";
  const { Workbench, workbenchLoadFailed, beginNavigation, beginNewConversation, waitingForConversation, showLandingView, showWorkbenchLoadStatus } =
    useWorkbenchLoading(isLandingView, navigationPending);

  const handleCopyRunPrompt = async (runId: string, provisionalPrompt?: string) => {
    const request = ++copyPromptRequestRef.current;
    const loadError = t("获取对话提示词失败，请稍后重试。");
    const emptyError = t("此对话没有可复制的提示词。");
    const clipboardError = t("复制提示词失败，请检查剪贴板权限。");
    setError(previous => [loadError, emptyError, clipboardError].includes(previous) ? "" : previous);

    const clipboard = navigator.clipboard;
    if (!clipboard || (!clipboard.write && !clipboard.writeText)) {
      setError(clipboardError);
      return;
    }
    const promptPromise = (async () => {
      let prompt = provisionalPrompt;
      if (!runId.startsWith("pending-")) {
        try {
          // Labels are display caches and may be stale. Read the selected Run
          // without switching conversations or falling back to a cached title.
          const snapshot = await runtimeService.history(runId);
          if (snapshot.runId !== runId) throw new Error("Run identity mismatch");
          prompt = snapshot.graph.originalGoal;
        } catch {
          throw new Error(loadError);
        }
      }
      // A slower request must not overwrite a newer copy selection.
      if (request !== copyPromptRequestRef.current) throw new Error("Copy superseded");
      if (!prompt) throw new Error(emptyError);
      return prompt;
    })();
    // ClipboardItem lets the browser receive the write during the user gesture,
    // even if reading the backend takes longer than transient activation lasts.
    try {
      if (clipboard.write && typeof ClipboardItem !== "undefined") {
        const blob = promptPromise.then(prompt => new Blob([prompt], { type: "text/plain" }));
        // A synchronous ClipboardItem/write failure can occur before Promise.all
        // subscribes; still consume a later backend rejection in that case.
        void blob.catch(() => {});
        await Promise.all([promptPromise, clipboard.write([new ClipboardItem({ "text/plain": blob })])]);
      } else {
        await clipboard.writeText(await promptPromise);
      }
    } catch (error) {
      if (request === copyPromptRequestRef.current) {
        setError(error instanceof Error && (error.message === loadError || error.message === emptyError) ? error.message : clipboardError);
      }
    }
  };

  const handleOpenFile = useStableCallback(async (request: OpenWorkspaceFileRequest) => {
    try {
      await runtimeService.openWorkspaceFile(request);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      setError(t("无法打开文件：{0}", localizeError(detail)));
    }
  });

  const openSettings = useStableCallback(() => {
    setSettingsFocus(null);
    handleOpenSettings();
  });
  const openUpdateSettings = useStableCallback(() => {
    setSettingsFocus("updates");
    handleOpenSettings();
  });
  const closeSettings = useStableCallback(() => {
    setSettingsFocus(null);
    handleCloseSettings();
  });

  const actions = {
    selectProject: useStableCallback(handleSelectProject), openProject: useStableCallback(handleOpenProject),
    copyRunPrompt: useStableCallback(handleCopyRunPrompt),
    cancelPromptCopy: useStableCallback(() => { copyPromptRequestRef.current += 1; }),
    removeProject: useStableCallback(handleRemoveWorkspaceConfirm), deleteRun: useStableCallback(handleDeleteRunConfirm),
    archiveProject: useStableCallback(handleArchiveProject), unarchiveProject: useStableCallback(handleUnarchiveProject),
    deleteRuns: useStableCallback(handleBatchDeleteConfirm),
    reorderProjects: useStableCallback(handleReorderProjects),
    pinRun: useStableCallback(handlePinRun), unpinRun: useStableCallback(handleUnpinRun),
    reorderRuns: useStableCallback(handleReorderRuns),
    archiveRun: useStableCallback(handleArchiveRun), unarchiveRun: useStableCallback(handleUnarchiveRun),
    newConversation: useStableCallback(handleNewConversation), send: useStableCallback(handleSendMessage),
    edit: useStableCallback(handleEditMessageSubmit), switchVersion: useStableCallback(handleSwitchMessageVersion),
    control: useStableCallback(control), addManualNode: useStableCallback(addManualNode),
    updateUnstartedNodeTask: useStableCallback(updateUnstartedNodeTask),
    openSettings,
    openUpdateSettings,
    openEditor: useStableCallback(() => setModal("editor")),
    openApproval: useStableCallback(() => setModal("approval")),
    openFile: handleOpenFile,
    plan: useStableCallback(async (val: string, options?: Parameters<typeof handlePlanGoal>[1]) => (await handlePlanGoal(val, options)) !== false),
  };
  const findProject = useStableCallback((repository: string) => projects.find(p => workspaceKey(p.path) === workspaceKey(repository)));
  const handleLoadRun = useStableCallback((id: string, source: "sidebar" | "search" | "notification" = "sidebar") => {
    if (!id || snapshots.isDeleted(id) || ((source === "sidebar" || id.startsWith("pending-")) && !runs.includes(id))) return;
    if (source === "notification") setModal(null);
    if (source !== "sidebar" && id === state.runId && !isPlanning && !recoveredPlanning) {
      runNavigation.cancel();
      clearRunUnread(id);
      setSelected("");
      return;
    }
    beginNavigation(); // Preload the workbench in parallel with the metadata read.
    if (id.startsWith("pending-")) {
      if (id === state.runId) { runNavigation.cancel(); return; }
      detachForeground(config.repository);
      const mode = runModes[id] === "serial" ? "serial" : "graph";
      const label = runLabels[id] || "";
      setState({ ...emptySnapshot, runId: id, config, planType: mode, phase: "planning", graph: { ...emptySnapshot.graph, originalGoal: label } });
      setPlannerStream({ ...initialPlannerStream, runId: id, stage: "planning", startedAt: Date.now() });
      restoreConversationEntries(id);
      setRouteType(mode);
      setGoal(label);
      setSelected("");
      setError("");
      return;
    }
    if (id !== state.runId || isPlanning || recoveredPlanning) detachForeground(config.repository);
    prefetchFileChangeSummary(id, () => runtimeService.getFileChanges(id, undefined, undefined, { offset: 0, limit: 60 }));
    void runNavigation.open(id, {
      repository: config.repository,
      findProject: source === "notification" ? findProject : undefined,
      onSelect: showSelectedRun,
      onForeignOwner: recordRunToWorkspace,
      onMissing(missing) {
        const viewed = snapshots.getView().runId === missing;
        forgetDeletedRun(missing);
        setError("");
        if (viewed) handleNewConversation();
      },
      onError: setError,
    });
  });

  const handleOpenNotificationRun = useStableCallback((id: string) => handleLoadRun(id.trim(), "notification"));
  openNotificationRunRef.current = handleOpenNotificationRun;

  useEffect(() => {
    if (!isBootstrapReady) return;
    return subscribeDesktopNotificationClicks(handleOpenNotificationRun);
  }, [isBootstrapReady, handleOpenNotificationRun]);

  const handleOpenSearch = useStableCallback(() => {
    setModal("search");
  });

  const handleSelectSearchMatch = useStableCallback((match: ConversationSearchMatch) => handleLoadRun(match.runId, "search"));

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey === event.ctrlKey || event.altKey || event.shiftKey) return;
      if (event.key.toLowerCase() !== "g") return;
      if (confirmModal) return;
      if (modal && modal !== "search") return;
      if (modal !== "search" && document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      event.preventDefault();
      setModal((prev) => (prev === "search" ? null : "search"));
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [modal, confirmModal]);

  const desktopTitlebar = useDesktopTitlebar();
  const isMacosDesktop = desktopTitlebar.platform === "macos";
  const isWindowsDesktop = desktopTitlebar.platform === "windows";

  return (
    <ComposerModels.Provider value={{ config, snapshot: state, envOverrides, ready: isBootstrapReady, save: saveComposerModels, rename: renameComposerConversation,
      authorHook: (prompt, sourceRunId) => {
        if (sourceRunId && sourceRunId !== state.runId) return false;
        if (sourceRunId && (state.planType ?? routeType) === "serial") {
          if (!state.graph.nodes.length || sourceRunId.startsWith("pending-")) {
            setError(t("Direct 会话正在启动，请稍后再提交 Hook。"));
            return false;
          }
          return handleSendMessage(prompt);
        }
        return startPlanGoal(prompt, undefined, "serial", undefined, true).accepted;
      } }}>
    <WorkspaceTerminalContext.Provider value={workspaceTerminals.control}>
    <div className={`app-background-root ${showLandingView ? "landing-active" : ""}${desktopTitlebar.visible ? " has-desktop-titlebar" : ""}`}>
      {desktopTitlebar.visible && desktopTitlebar.platform && (
        <DesktopTitlebar
          platform={desktopTitlebar.platform}
          isMaximized={desktopTitlebar.isMaximized}
          onMinimize={desktopTitlebar.onMinimize}
          onToggleMaximize={desktopTitlebar.onToggleMaximize}
          onClose={desktopTitlebar.onClose}
        />
      )}
      <FloatingPathsBackground
        className="aspect-16/9 flex items-center justify-center"
        position={-1}
        active={showLandingView && !modal && !confirmModal}
        background={landingBackground}
      >
        <div className={`app-shell ${showLandingView ? "landing-active" : ""} ${landingBackground === "dots" ? "dots-active" : ""}${isMacosDesktop ? " is-tauri-macos" : ""}${isWindowsDesktop ? " is-tauri-windows" : ""}`}>
          <Sidebar
            projects={projects}
            activeRepo={config.repository}
            onSelectProject={actions.selectProject}
            onOpenProject={actions.openProject}
            isOpeningProject={isOpeningProject}
            onRemoveProject={actions.removeProject}
            onArchiveProject={actions.archiveProject}
            onUnarchiveProject={actions.unarchiveProject}
            onReorderProjects={actions.reorderProjects}
            openedProjectSeq={openedProjectSeq}
            runs={runs}
            archivedRunIds={archivedRunIdSet}
            hookRuns={hookRuns}
            pinnedRuns={pinnedRuns}
            runLabels={runLabels}
            runUpdatedAt={runUpdatedAt}
            runCardKeys={runCardKeys}
            initialRunIds={initialRunIds}
            isReady={isSidebarReady}
            currentRunId={state.runId}
            loadingRunId={loadingRunId}
            runIndicators={runIndicators}
            onLoadRun={handleLoadRun}
            onCopyRunPrompt={actions.copyRunPrompt}
            onCancelPendingPromptCopy={actions.cancelPromptCopy}
            onPinRun={actions.pinRun}
            onUnpinRun={actions.unpinRun}
            onReorderRuns={actions.reorderRuns}
            onArchiveRun={actions.archiveRun}
            onUnarchiveRun={actions.unarchiveRun}
            onDeleteRun={actions.deleteRun}
            onDeleteRuns={actions.deleteRuns}
            onNewConversation={actions.newConversation}
            onOpenSearch={handleOpenSearch}
            onOpenSettings={actions.openSettings}
            hasUpdateAvailable={
              updater.snapshot.supported &&
              (updater.snapshot.status === "available" ||
                updater.snapshot.status === "ready-to-restart")
            }
          />

          <main
            className={`main${workspaceTerminals.hasDockedTerminal ? " has-docked-terminal" : ""}`}
            onKeyDown={handleLayoutEnterKeyDown}
          >
            {/* 全局悬浮横幅 (居中于工作区主体，排除侧边栏) */}
            <div className="floating-error-banner-container">
              {desktopBackend.isDesktop && modal !== "settings" && desktopBackend.phase === "error" && (
                <div
                  className="workbench-module-status desktop-backend-status is-error"
                  role="alert"
                  data-testid="desktop-backend-status"
                  data-phase={desktopBackend.phase}
                >
                  <span className="desktop-backend-status-text">
                    {localizeError(desktopBackend.error || t("无法连接桌面后端服务，请重试或重启应用。"))}
                  </span>
                  <button
                    type="button"
                    className="desktop-backend-retry"
                    onClick={() => void retryDesktopBackend()}
                  >
                    {t("重试")}
                  </button>
                </div>
              )}
              {hostPreflight && !hostPreflight.gitAvailable && modal !== "settings" && (
                <div
                  className={`workbench-module-status desktop-backend-status${gitBootstrap?.phase === "downloading" ? "" : " is-error"}`}
                  role={gitBootstrap?.phase === "downloading" ? "status" : "alert"}
                  data-testid="host-preflight-status"
                >
                  <span className="desktop-backend-status-text">
                    {gitBootstrap?.phase === "downloading"
                      ? t("正在自动下载并配置 Git 运行时，请稍候…")
                      : gitBootstrap?.phase === "failed"
                        ? t("自动下载 Git 失败：{0}。请检查网络后重试，或手动安装 Git 后重新检查。", gitBootstrap.error || t("未知错误"))
                        : (hostPreflight.gitError || t("未检测到可用的 Git，请先安装 Git 或 Xcode Command Line Tools（macOS：`xcode-select --install`）后重新检查。"))}
                  </span>
                  {gitBootstrap?.phase === "failed" && (
                    <button
                      type="button"
                      className="desktop-backend-retry"
                      onClick={() => void handleRetryGitBootstrap()}
                    >
                      {t("重试下载")}
                    </button>
                  )}
                  {gitBootstrap?.phase !== "downloading" && (
                    <button
                      type="button"
                      className="desktop-backend-retry"
                      disabled={recheckingHostPreflight}
                      onClick={() => void recheckHostPreflight()}
                    >
                      {recheckingHostPreflight ? t("正在检查…") : t("重新检查")}
                    </button>
                  )}
                </div>
              )}
              {waitingForConversation && showWorkbenchLoadStatus && modal !== "settings" && (
                workbenchLoadFailed ? (
                  <div className="workbench-module-status is-error" role="alert">
                    <span>{t("无法加载对话界面。刷新页面可重试，但未发送的附件可能丢失；后台任务不受影响。")}</span>
                  </div>
                ) : (
                  <div className="workbench-module-loading" role="status" aria-label={t("正在加载对话界面…")}>
                    <LoaderCircle size={18} className="spin" aria-hidden="true" />
                  </div>
                )
              )}
              <UpdateBanner
                snapshot={updater.snapshot}
                hidden={modal === "settings"}
                onOpenSettings={actions.openUpdateSettings}
                onInstallAndRestart={() => void updater.installAndRestart()}
                onCancelDownload={updater.cancelDownload}
                onRestart={() => void updater.restartApp()}
                onDismiss={updater.dismissBanner}
              />
              <AnimatePresence>
                {/* Settings owns its own save/language/auth errors; unrelated
                    application failures must not float over the modal. */}
                {error && modal !== "settings" && !(
                  desktopBackend.isDesktop &&
                  desktopBackend.phase === "error" &&
                  desktopBackend.error &&
                  (error === desktopBackend.error || error === `Error: ${desktopBackend.error}` || error === `DesktopBackendError: ${desktopBackend.error}`)
                ) && (
                  <motion.div
                    key="floating-error-banner"
                    className="floating-error-banner"
                    role="alert"
                    initial={{ opacity: 0, y: -20, scale: 0.96 }}
                    animate={{ opacity: 1, y: 0, scale: 1 }}
                    exit={{ opacity: 0, y: -16, scale: 0.96 }}
                    transition={{ duration: 0.22, ease: [0.16, 1, 0.3, 1] }}
                  >
                    <div className="floating-error-icon">
                      <AlertTriangle size={15} />
                    </div>
                    <div className="floating-error-content">
                      <span className="floating-error-text">{localizeError(error)}</span>
                      {retryPlannerReplacement && (
                        <button type="button" className="floating-error-retry" onClick={retryPlannerReplacement}>
                          {t("重试启动替换回合")}
                        </button>
                      )}
                      {pendingResume?.error === error && pendingResume.runId === state.runId && state.paused &&
                        pendingResume.generation === foregroundGeneration.current && (
                          <button type="button" className="floating-error-retry" disabled={busy}
                            onClick={() => void run(async () => {
                              const receipt = snapshots.getView();
                              if (receipt.runId !== pendingResume.runId) return false;
                              await resumeAcceptedConversation(receipt, pendingResume.generation);
                            })}>
                            {t("重试恢复执行")}
                          </button>
                        )}
                    </div>
                    <button
                      type="button"
                      className="floating-error-close"
                      aria-label={t("关闭错误提示")}
                      onClick={() => setError("")}
                    >
                      <X size={14} />
                    </button>
                  </motion.div>
                )}
              </AnimatePresence>
            </div>

            {/* Shared inputs must stay opaque; only local content/decorations fade. */}
            <div className="main-view-stage">
              {showLandingView || !Workbench ? (
                <LandingView
                  key="landing-view"
                  background={landingBackground}
                  goal={landingGoal}
                  setGoal={handleLandingGoalChange}
                  onPlanGoal={actions.plan}
                  isBusy={waitingForConversation || busy || isPlanning || backendPlanning || repositoryBlocked}
                  planMode={planMode}
                  onPlanModeChange={setPlanMode}
                  isWorking={!waitingForConversation && isAgentWorking}
                  onInterrupt={handleInterrupt}
                  repository={config?.repository}
                  draftStore={landingComposerDraftsRef.current}
                  draftKey={landingDraftKey(config?.repository)}
                />
              ) : (
                <div
                  key="workspace-view"
                  className="workspace-view-wrapper"
                  inert={navigationPending ? true : undefined}
                  aria-busy={navigationPending || undefined}
                >
                  <Workbench
                    key={workbenchIdentityRef.current.key}
                    state={state}
                    transcriptRunId={transcriptRunId}
                    composerDrafts={composerDrafts}
                    activity={activity}
                    routeType={routeType}
                    selected={selected}
                    setSelected={setSelected}
                    selectedMergerId={selectedMergerId}
                    setSelectedMergerId={setSelectedMergerId}
                    failedPlanning={failedPlanning || (state.planning?.status === "failed" ? state.planning : null)}
                    effectiveMessages={effectiveMessages}
                    onEditMessage={handleStartEditMessage}
                    editingMessage={editingMessage}
                    editPrefillText={editPrefillText}
                    onEditPrefillTextChange={setEditPrefillText}
                    onCancelEditMessage={handleCancelEditMessage}
                    onEditMessageSubmit={actions.edit}
                    onSwitchMessageVersion={actions.switchVersion}
                    rolledBackSteerKeys={rolledBackSteerKeys}
                    revertedPlannerSteerIds={revertedPlannerSteers}
                    onRollbackSteers={handleRollbackSteers}
                    onWithdrawMessages={async (node, requestId, queued) => {
                      const generation = foregroundGeneration.current;
                      const result = await runtimeService.withdrawMessages(state.runId, node, requestId, queued);
                      applyForegroundSnapshot(result.snapshot, generation, true);
                      return result.messages;
                    }}
                    onInterrupt={handleInterrupt}
                    isPlanning={isPlanning || backendPlanning || !!recoveredPlanning}
                    plannerStream={plannerStream}
                    recoveredPlanningId={recoveredPlanning?.planningId || (!isPlanning && backendPlanning ? (state.planningId || state.planning?.planningId) : undefined)}
                    onSendMessage={actions.send}
                    onContinuePlanner={continuePlanner}
                    onRequestConfirmation={setConfirmModal}
                    onControl={actions.control}
                    onUpdateUnstartedNodeTask={actions.updateUnstartedNodeTask}
                    onAddManualNode={actions.addManualNode}
                    onOpenEditor={actions.openEditor}
                    onOpenApproval={actions.openApproval}
                    onOpenFile={actions.openFile}
                    repoInfo={repoInfo}
                    config={config}
                    active={active}
                    locked={locked}
                    pendingRequest={busy}
                    publishing={publishing}
                    publicationFailed={publicationFailed}
                    nodes={nodes}
                    edges={edges}
                    tokens={tokens}
                  />
                </div>
              )}
            </div>
            {workspaceTerminals.supported && (
              <WorkspaceTerminalHost
                docks={workspaceTerminals.docks}
                onCreate={workspaceTerminals.createTerminal}
                onSelect={workspaceTerminals.selectTerminal}
                activeWorkspaceKey={workspaceTerminals.activeWorkspaceKey}
                onMinimize={workspaceTerminals.minimizeTerminal}
                onToggleMaximize={workspaceTerminals.toggleMaximizeTerminal}
                onClose={workspaceTerminals.closeTerminal}
                onFinishClose={workspaceTerminals.finishCloseTerminal}
                onRestart={workspaceTerminals.restartTerminal}
                onSetHeight={workspaceTerminals.setTerminalHeight}
                onWriteInput={workspaceTerminals.writeTerminalInput}
                onResize={workspaceTerminals.resizeTerminal}
                attachOutputListener={workspaceTerminals.attachOutputListener}
              />
            )}
          </main>

          {/* Modals with Opening and Closing Animations */}
          <Suspense fallback={null}>
            <AnimatePresence>
              {modal === "settings" && (
                <SettingsModal
                  key="settings-modal"
                  isOpen={true}
                  onClose={closeSettings}
                  config={config}
                  dataPath={dataPath}
                  envOverrides={envOverrides}
                  conversationScoped={!!state.runId}
                  focusUpdate={settingsFocus === "updates"}
                  onSaveConfig={handleSaveConfig}
                />
              )}

              {modal === "editor" && (
                <EditorModal
                  key={`editor-modal-${state.runId || currentRepoPath}`}
                  isOpen={true}
                  onClose={() => setModal(null)}
                  initialGraph={state.graph.nodes.length ? state.graph : emptyGraph}
                  busy={busy}
                  active={active}
                  onSave={save}
                  onError={setError}
                />
              )}

              {modal === "approval" && (
                <ApprovalModal
                  key="approval-modal"
                  isOpen={true}
                  onClose={() => setModal(null)}
                  state={state}
                  config={config}
                  busy={busy || repositoryBlocked}
                  onAdjustPlan={() => setModal("editor")}
                  onApprove={() => control("approve")}
                />
              )}

              {modal === "search" && (
                <SearchModal
                  key={`search-modal-${currentRepoPath}`}
                  repository={config.repository}
                  currentRunId={state.runId}
                  archivedRunIds={archivedRunIdSet}
                  runLabels={runLabels}
                  onClose={() => setModal(null)}
                  onSelectMatch={handleSelectSearchMatch}
                />
              )}

              {confirmModal && (
                <ConfirmModal
                  key="confirm-modal"
                  config={confirmModal}
                  onClose={() => setConfirmModal(null)}
                />
              )}
            </AnimatePresence>
          </Suspense>
        </div>
      </FloatingPathsBackground>
    </div>
    </WorkspaceTerminalContext.Provider>
    </ComposerModels.Provider>
  );
}

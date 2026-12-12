import { lazy, Suspense, useEffect, useState, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { AlertTriangle, LoaderCircle, X } from "lucide-react";
import { motion, AnimatePresence } from "motion/react";
import { t, localizeError } from "./i18n";
import { emptyGraph, emptySnapshot, type OpenWorkspaceFileRequest } from "./types";
import { tokens } from "./tokens";
import { runHasActiveExecutions } from "./lib/runPhase";
import { runtimeService } from "./services/runtime";
import { ComposerModels } from "./services/composerCommands";
import { landingDraftKey } from "./services/landingDraft";
import { applyAccentColor, useAccentColor, useCompletionNotifications, useLandingBackground } from "./services/displayPreferences";
import { DesktopTitlebar, useDesktopTitlebar } from "./components/layout/DesktopTitlebar";
import { Sidebar } from "./components/layout/Sidebar";
import { UpdateBanner } from "./components/UpdateBanner";
import { LandingView } from "./components/views/LandingView";
import { FloatingPathsBackground } from "./components/ui/floating-paths";
import { WorkspaceTerminalHost } from "./components/terminal/WorkspaceTerminalHost";
import { WorkspaceTerminalContext } from "./hooks/useWorkspaceTerminals";
import { useAppUpdater } from "./hooks/useAppUpdater";
import { useSnapshotState } from "./hooks/useSnapshotState";
import { useSnapshotPolling } from "./hooks/useSnapshotPolling";
import { usePlannerLifecycle } from "./hooks/usePlannerLifecycle";
import { useStableCallback } from "./hooks/useStableCallback";
import { useWorkspaceRunIndex } from "./hooks/useWorkspaceRunIndex";
import { useWorkbenchLoading } from "./hooks/useWorkbenchLoading";
import { useAmbientHooks } from "./features/ambientHooks/useAmbientHooks";
import { useConversationActions } from "./features/conversation/useConversationActions";
import { useConversationSession } from "./features/conversation/useConversationSession";
import { useMessageActions } from "./features/conversation/useMessageActions";
import { useRunOperations } from "./features/conversation/useRunOperations";
import { useGraphActions } from "./features/planner/useGraphActions";
import { usePlannerSession } from "./features/planner/usePlannerSession";
import { useSettings, useSettingsActions } from "./features/settings/useSettings";
import { WorkspaceStore } from "./features/workspace/workspaceStore";
import { useWorkspaceActions } from "./features/workspace/useWorkspaceActions";
import { useWorkspaceBootstrap } from "./features/workspace/useWorkspaceBootstrap";

const ApprovalModal = lazy(() => import("./components/modals/ApprovalModal"));
const ConfirmModal = lazy(() =>
  import("./components/modals/ConfirmModal").then(module => ({ default: module.ConfirmModal }))
);
const SettingsModal = lazy(() => import("./components/modals/SettingsModal"));
const EditorModal = lazy(() => import("./components/modals/EditorModal"));
const SearchModal = lazy(() => import("./components/modals/SearchModal"));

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
  const [state, , snapshots] = useSnapshotState(emptySnapshot);
  const activity = useSyncExternalStore(snapshots.subscribeView, snapshots.getActivity);
  const updater = useAppUpdater({ scheduleStartupCheck: true });
  const [workspaceStore] = useState(() => new WorkspaceStore());
  const settings = useSettings(workspaceStore, state.runId);
  const { config, repoInfo, dataPath, envOverrides, isBootstrapReady } = settings;
  const conversations = useWorkspaceRunIndex(snapshots, state, config.repository, completionNotifications);
  const { index, currentRepoPath, allRunIds, activeWorkingRunIds } = conversations;
  const operations = useRunOperations(snapshots, index, config);
  const { modal, setModal, confirmModal, setConfirmModal, error, setError, busy, repositoryBlocked, loadingRunId, retryResume } = operations;

  // Settings can be ready before compatibility indexing and foreground restore.
  // Directory discovery must not race either into choosing the startup view.
  const [isInitialViewReady, setIsInitialViewReady] = useState(false);
  const planner = usePlannerSession(state, activity, operations, isInitialViewReady);
  const { isPlanning, backendPlanning, recoveredPlanning, failedPlanning, plannerStream, routeType, isAgentWorking } = planner;
  const session = useConversationSession(state, operations, planner, dataPath, conversations.runLabels);
  const { isSidebarReady, supportsAmbientHooks, desktopBackend, retryDesktopBackend, hostPreflight,
    recheckingHostPreflight, gitBootstrap, handleRetryGitBootstrap, recheckHostPreflight } = useWorkspaceBootstrap(
    workspaceStore, settings, operations, planner, session.resetSessionMessages, setIsInitialViewReady,
  );
  const workspace = useWorkspaceActions(workspaceStore, settings, operations, session, planner.planningRecovery);
  const { workspaceTerminals } = workspace;
  const settingsActions = useSettingsActions(settings, operations, session.detachForeground);
  useSnapshotPolling(snapshots, allRunIds, state.runId, state.phase, runHasActiveExecutions(state),
    // While a live Planner SSE stream owns this Run's draft topology, durable
    // snapshot polls must not clobber the incrementally assembled graph.
    isPlanning && plannerStream.runId && !plannerStream.runId.startsWith("pending-") ? plannerStream.runId : "",
    isBootstrapReady,
    activeWorkingRunIds, completionNotifications);

  // A recovered Planner turn must not lock the composer: the user may still
  // steer the live process or send a follow-up once the turn settles.
  const navigationPending = loadingRunId !== null && loadingRunId !== state.runId;
  // Navigation pending already locks the retained workbench via `inert`, so do
  // not toggle `locked` during a conversation switch (which briefly dims the
  // composer and buttons to their disabled opacity and causes a visible flash).
  const locked = busy || repositoryBlocked;
  const isLandingView = !state.runId && state.graph.nodes.length === 0 &&
    !isPlanning &&
    !recoveredPlanning &&
    !failedPlanning &&
    state.phase !== "planning_failed";
  const workbench = useWorkbenchLoading(isLandingView, navigationPending);
  const { Workbench, workbenchLoadFailed, waitingForConversation, showLandingView, showWorkbenchLoadStatus } = workbench;
  const conversation = useConversationActions({ state, operations, session, planner, settings, conversations, workspace, workbench });
  const graph = useGraphActions(state, planner, operations);
  const { startPlanGoal, handlePlanGoal, continuePlanner } = usePlannerLifecycle({
    state, operations, planner, session, isBootstrapReady, completionNotifications, envOverrides,
  });
  const messages = useMessageActions(state, operations, planner, session, startPlanGoal, isBootstrapReady);
  const { retryPlannerReplacement } = messages;
  const { hookRuns, authorHook } = useAmbientHooks(state, operations, routeType,
    isInitialViewReady && supportsAmbientHooks, startPlanGoal, messages.send);
  const plan = useStableCallback(async (val: string, options?: Parameters<typeof handlePlanGoal>[1]) =>
    (await handlePlanGoal(val, options)) !== false);
  const openEditor = useStableCallback(() => setModal("editor"));
  const openApproval = useStableCallback(() => setModal("approval"));
  const openFile = useStableCallback(async (request: OpenWorkspaceFileRequest) => {
    try {
      await runtimeService.openWorkspaceFile(request);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      setError(t("无法打开文件：{0}", localizeError(detail)));
    }
  });
  const handleOpenSearch = useStableCallback(() => {
    setModal("search");
  });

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
    <ComposerModels.Provider value={{
      config, snapshot: state, envOverrides, ready: isBootstrapReady, save: settingsActions.saveComposerModels,
      rename: conversation.renameComposerConversation, supportsAmbientHooks, authorHook,
    }}>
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
            projects={workspace.projects}
            activeRepo={config.repository}
            onSelectProject={workspace.selectProject}
            onOpenProject={workspace.openProject}
            isOpeningProject={workspace.isOpeningProject}
            onRemoveProject={workspace.removeProject}
            onArchiveProject={workspace.archiveProject}
            onUnarchiveProject={workspace.unarchiveProject}
            onReorderProjects={workspace.reorderProjects}
            openedProjectSeq={workspace.openedProjectSeq}
            runs={conversations.runs}
            archivedRunIds={conversations.archivedRunIdSet}
            hookRuns={hookRuns}
            pinnedRuns={conversations.pinnedRuns}
            runLabels={conversations.runLabels}
            runUpdatedAt={conversations.runUpdatedAt}
            runCardKeys={conversations.runCardKeys}
            initialRunIds={conversations.initialRunIds}
            isReady={isSidebarReady}
            currentRunId={state.runId}
            loadingRunId={loadingRunId}
            runIndicators={conversations.runIndicators}
            onLoadRun={conversation.handleLoadRun}
            onCopyRunPrompt={conversation.copyRunPrompt}
            onCancelPendingPromptCopy={conversation.cancelPromptCopy}
            onPinRun={conversation.pinRun}
            onUnpinRun={conversation.unpinRun}
            onReorderRuns={conversation.reorderRuns}
            onArchiveRun={conversation.archiveRun}
            onUnarchiveRun={conversation.unarchiveRun}
            onDeleteRun={conversation.deleteRun}
            onDeleteRuns={conversation.deleteRuns}
            onNewConversation={conversation.newConversation}
            onOpenSearch={handleOpenSearch}
            onOpenSettings={settingsActions.openSettings}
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
                onOpenSettings={settingsActions.openUpdateSettings}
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
                      {retryResume && (
                        <button type="button" className="floating-error-retry" disabled={busy} onClick={retryResume}>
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
                  goal={session.landingGoal}
                  setGoal={session.handleLandingGoalChange}
                  onPlanGoal={plan}
                  isBusy={waitingForConversation || busy || isPlanning || backendPlanning || repositoryBlocked}
                  planMode={planner.planMode}
                  onPlanModeChange={planner.setPlanMode}
                  isWorking={!waitingForConversation && isAgentWorking}
                  onInterrupt={planner.handleInterrupt}
                  repository={config?.repository}
                  draftStore={session.landingComposerDraftsRef.current}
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
                    key={session.workbenchKey}
                    state={state}
                    transcriptRunId={planner.transcriptRunId}
                    composerDrafts={session.composerDrafts}
                    activity={activity}
                    routeType={routeType}
                    selected={planner.selected}
                    setSelected={planner.setSelected}
                    selectedMergerId={planner.selectedMergerId}
                    setSelectedMergerId={planner.setSelectedMergerId}
                    failedPlanning={failedPlanning || (state.planning?.status === "failed" ? state.planning : null)}
                    effectiveMessages={session.effectiveMessages}
                    onEditMessage={session.handleStartEditMessage}
                    editingMessage={session.editingMessage}
                    editPrefillText={session.editPrefillText}
                    onEditPrefillTextChange={session.setEditPrefillText}
                    onCancelEditMessage={session.handleCancelEditMessage}
                    onEditMessageSubmit={messages.edit}
                    onSwitchMessageVersion={messages.switchVersion}
                    rolledBackSteerKeys={session.rolledBackSteerKeys}
                    revertedPlannerSteerIds={session.revertedPlannerSteers}
                    onRollbackSteers={session.handleRollbackSteers}
                    onWithdrawMessages={messages.withdrawMessages}
                    onInterrupt={planner.handleInterrupt}
                    isPlanning={isPlanning || backendPlanning || !!recoveredPlanning}
                    plannerStream={plannerStream}
                    recoveredPlanningId={recoveredPlanning?.planningId || (!isPlanning && backendPlanning ? (state.planningId || state.planning?.planningId) : undefined)}
                    onSendMessage={messages.send}
                    onContinuePlanner={continuePlanner}
                    onRequestConfirmation={setConfirmModal}
                    onControl={graph.control}
                    onUpdateUnstartedNodeTask={graph.updateUnstartedNodeTask}
                    onAddManualNode={graph.addManualNode}
                    onOpenEditor={openEditor}
                    onOpenApproval={openApproval}
                    onOpenFile={openFile}
                    repoInfo={repoInfo}
                    config={config}
                    active={planner.active}
                    locked={locked}
                    pendingRequest={busy}
                    publishing={planner.publishing}
                    publicationFailed={planner.publicationFailed}
                    nodes={planner.nodes}
                    edges={planner.edges}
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
                  onClose={settingsActions.closeSettings}
                  config={config}
                  dataPath={dataPath}
                  envOverrides={envOverrides}
                  conversationScoped={!!state.runId}
                  focusUpdate={settingsActions.settingsFocus === "updates"}
                  onSaveConfig={settingsActions.handleSaveConfig}
                />
              )}

              {modal === "editor" && (
                <EditorModal
                  key={`editor-modal-${state.runId || currentRepoPath}`}
                  isOpen={true}
                  onClose={() => setModal(null)}
                  initialGraph={state.graph.nodes.length ? state.graph : emptyGraph}
                  busy={busy}
                  active={planner.active}
                  onSave={graph.save}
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
                  onApprove={() => graph.control("approve")}
                />
              )}

              {modal === "search" && (
                <SearchModal
                  key={`search-modal-${currentRepoPath}`}
                  repository={config.repository}
                  currentRunId={state.runId}
                  archivedRunIds={conversations.archivedRunIdSet}
                  runLabels={conversations.runLabels}
                  onClose={() => setModal(null)}
                  onSelectMatch={conversation.handleSelectSearchMatch}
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

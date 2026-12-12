import { useEffect, useState, useSyncExternalStore } from "react";
import { useStableCallback } from "../../hooks/useStableCallback";
import { useWorkspaceTerminals } from "../../hooks/useWorkspaceTerminals";
import { t } from "../../i18n";
import { runtimeService } from "../../services/runtime";
import { normalizeWorkspacePath, selectWorkspaceProject, workspaceKey } from "../../services/workspaceConversations";
import { emptySnapshot, type ProjectItem } from "../../types";
import type { ConversationSession } from "../conversation/useConversationSession";
import type { RunOperations } from "../conversation/useRunOperations";
import type { PlannerSession } from "../planner/usePlannerSession";
import type { Settings } from "../settings/useSettings";
import type { WorkspaceStore } from "./workspaceStore";

export function useWorkspaceActions(workspace: WorkspaceStore, settings: Settings, operations: RunOperations,
  session: ConversationSession, planningRecovery: PlannerSession["planningRecovery"]) {
  const projects = useSyncExternalStore(workspace.subscribe, workspace.getSnapshot);
  const { config: { repository }, isBootstrapReady, selectRepository } = settings;
  const { repositoryStatus, run, setConfirmModal, foregroundGeneration, index, snapshots } = operations;
  const { detachForeground, showHome, forgetRuns, clearWorkspaceDraft } = session;
  const workspaceTerminals = useWorkspaceTerminals(repository);
  const [isOpeningProject, setIsOpeningProject] = useState(false);
  const [openedProjectSeq, setOpenedProjectSeq] = useState(0);

  const openProject = useStableCallback(() => {
    if (isOpeningProject) return;
    setIsOpeningProject(true);
    return run(async () => {
      try {
        const pending = planningRecovery.capture(repository);
        const info = await runtimeService.pickRepository();
        if (!planningRecovery.current(pending)) return;
        if (!info) {
          void planningRecovery.restore(pending, snapshots.getView());
          return;
        }
        const path = normalizeWorkspacePath(info.path);
        const scope = detachForeground(path);
        workspace.open(info);
        selectRepository(path, { ...info, path });
        setOpenedProjectSeq(seq => seq + 1);
        showHome(path);
        void planningRecovery.restore(scope, emptySnapshot);
      } finally {
        setIsOpeningProject(false);
      }
    });
  });

  // Notification navigation binds a project only after the target read succeeds,
  // without detaching again or passing through the landing view.
  const selectProjectIdentity = (project: ProjectItem) => {
    const path = normalizeWorkspacePath(project.path);
    selectRepository(path, { name: project.name, path });
    workspace.select(project);
  };

  const selectProject = useStableCallback((project: ProjectItem) => {
    if (workspaceKey(repository) === workspaceKey(project.path)) return;
    const path = normalizeWorkspacePath(project.path);
    detachForeground(path);
    selectProjectIdentity(project);
    showHome(path);
  });

  const leaveProject = (nextRepository = "") => {
    detachForeground("");
    selectRepository(nextRepository, null);
    showHome(nextRepository);
  };

  // A missing source directory only invalidates its binding. Keep its
  // conversations and drafts in case the same path becomes available again.
  const forgetMissingWorkspace = useStableCallback(() => {
    if (!workspaceKey(repository)) return;
    workspace.remove(repository);
    // Neither the picker nor bootstrap should be detached by a status check.
    if (isOpeningProject || !isBootstrapReady) return;
    leaveProject(selectWorkspaceProject(workspace.getSnapshot(), "")?.path);
  });
  useEffect(() => {
    if (repository && !repositoryStatus?.valid && repositoryStatus?.missing === true) forgetMissingWorkspace();
  }, [repository, forgetMissingWorkspace, isBootstrapReady, isOpeningProject, repositoryStatus]);

  const removeProject = useStableCallback((project: ProjectItem) => {
    setConfirmModal({
      title: t("移除项目"),
      message: t("确定从项目列表中移除「{0}」吗？", project.name),
      detail: t("路径: {0}\n将删除此项目的所有会话日志及缓存，不会删除源项目文件。", project.path),
      confirmText: t("移除项目"),
      danger: true,
      onConfirm: () => run(async () => {
        const key = workspaceKey(project.path);
        const generation = foregroundGeneration.current;
        if (index.getSnapshot().workspaceRuns[key]?.some(id => id.startsWith("pending-"))) {
          throw new Error(t("项目仍有正在进行的任务，请先停止并等待结束。"));
        }
        // Only the backend knows the complete set, including Runs never opened here.
        const deleted = await runtimeService.deleteWorkspace(project.path);
        forgetRuns(new Set(deleted), key);
        clearWorkspaceDraft(project.path);
        workspaceTerminals.closeTerminalForPath(project.path);
        workspace.remove(project.path);
        if (generation === foregroundGeneration.current && workspaceKey(repository) === key) leaveProject();
      }),
    });
  });

  const archiveProject = useStableCallback((project: ProjectItem) => {
    workspace.archive(project, true);
    if (workspaceKey(repository) !== workspaceKey(project.path)) return;
    const next = selectWorkspaceProject(workspace.getSnapshot(), "");
    if (next) selectProject(next);
    else leaveProject();
  });
  const unarchiveProject = useStableCallback((project: ProjectItem) => {
    workspace.archive(project, false);
    const restored = workspace.findProject(project.path);
    if (!repository && restored) selectProject(restored);
  });

  return {
    projects, workspaceTerminals, isOpeningProject, openedProjectSeq, openProject, selectProject, selectProjectIdentity,
    removeProject, archiveProject, unarchiveProject, reorderProjects: workspace.reorder, findProject: workspace.findProject,
  };
}

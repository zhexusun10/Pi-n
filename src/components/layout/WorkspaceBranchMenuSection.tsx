import { useRef } from "react";
import { ArrowDownToLine, RefreshCw } from "lucide-react";
import { t } from "../../i18n";
import { branchAheadBehind, type BranchSyncOperation, type WorkspaceBranchState } from "../../hooks/useWorkspaceBranchStatus";

/** Local branch status and explicit remote actions for the active workspace. */
export function WorkspaceBranchMenuSection({ branch, onSynced }: {
  branch: WorkspaceBranchState;
  /** Called after a successful pull (or when the branch disappeared) so the menu can close. */
  onSynced: (restoreFocus: boolean) => void;
}) {
  const { status, busy, error } = branch;
  const pullButton = useRef<HTMLButtonElement>(null);
  const refreshButton = useRef<HTMLButtonElement>(null);
  if (!status) return null;
  const { branch: name, upstream, ahead, behind, commit } = status;
  const canPull = Boolean(name && upstream && behind);
  const title = name ?? t("分离的 HEAD");
  let detail = branchAheadBehind(status);
  if (!detail) {
    if (!name) detail = commit ?? "";
    else if (!commit) detail = t("尚无提交");
    else if (!upstream) detail = t("无上游分支");
    else detail = ahead === 0 && behind === 0 ? t("已同步") : t("上游状态未知");
  }
  const run = async (operation: BranchSyncOperation) => {
    const focused = document.activeElement === (operation === "pull" ? pullButton.current : refreshButton.current);
    const result = await branch.sync(operation);
    if (result && (!result.status || operation === "pull")) onSynced(focused);
  };
  return <>
    <div className="workspace-branch-menu-summary">
      <div className="workspace-branch-menu-title">
        <strong title={title}>{title}</strong>
        <code>{commit}</code>
      </div>
      <div role="status" className="workspace-branch-menu-status">
        {upstream ? <>
          <span className="workspace-branch-menu-upstream" title={upstream}>{upstream}</span>
          <span title={t("上游 {0} · 领先 {1} · 落后 {2}", upstream, ahead ?? "—", behind ?? "—")}>
            ↑{ahead ?? "—"} · {behind ?? "—"}↓
          </span>
        </> : detail}
      </div>
      {error && <div role="alert" className="workspace-branch-error">{error}</div>}
    </div>
    <div className="context-menu-divider workspace-branch-menu-divider" />
    {canPull && <button ref={pullButton} type="button" role="menuitem" tabIndex={-1} className="context-menu-item" data-keep-menu-open="true"
      aria-disabled={busy !== null} onClick={() => void run("pull")}>
      <ArrowDownToLine size={14} aria-hidden="true" />
      {busy === "pull" ? t("拉取中…") : "Pull"}
    </button>}
    <button ref={refreshButton} type="button" role="menuitem" tabIndex={-1} className="context-menu-item" data-keep-menu-open="true"
      aria-disabled={busy !== null} onClick={() => void run("refresh")}>
      <RefreshCw size={14} aria-hidden="true" />
      {busy === "refresh" ? t("刷新中…") : t("刷新Git状态")}
    </button>
    <div className="context-menu-divider workspace-branch-menu-divider" />
  </>;
}

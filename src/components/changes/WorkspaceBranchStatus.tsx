import { useEffect, useRef, useState } from "react";
import { ArrowDownToLine, RefreshCw } from "lucide-react";
import { ContextMenu, type ContextMenuAnchor } from "../ui/context-menu";
import { localizeError, t } from "../../i18n";
import { runtimeService } from "../../services/runtime";
import { startVisibilityPolling } from "../../services/visibilityPolling";
import type { GitBranchStatus } from "../../types";

type Operation = "fetch" | "pull";

export function WorkspaceBranchStatus({ repository }: { repository: string }) {
  const [status, setStatus] = useState<GitBranchStatus | null>(null);
  const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
  const pullButton = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState<Operation | null>(null);
  const [error, setError] = useState("");
  const refresh = useRef<() => void>(undefined);
  const action = useRef<AbortController | null>(null);
  const revision = useRef(0);

  useEffect(() => {
    const controller = new AbortController();
    const polling = startVisibilityPolling(async () => {
      const since = revision.current;
      if (action.current) return 60_000;
      let next: GitBranchStatus | null = null;
      try {
        const result = await runtimeService.repositoryStatus(repository, controller.signal, true);
        next = result.branchStatus ?? null;
      } catch { return 60_000; }
      if (!controller.signal.aborted && since === revision.current) {
        setStatus(next);
        if (!next) setMenu(null);
      }
      return 60_000;
    });
    refresh.current = polling.wake;
    window.addEventListener("focus", polling.wake);
    return () => {
      window.removeEventListener("focus", polling.wake);
      controller.abort();
      action.current?.abort();
      action.current = null;
      polling();
      refresh.current = undefined;
    };
  }, [repository]);

  if (!status) return null;
  const { branch, upstream, ahead, behind, commit, defaultBranch } = status;
  const canPull = Boolean(branch && upstream && behind);
  const sync = async (operation: Operation) => {
    if (action.current) return;
    setError("");
    if (!branch || !upstream) {
      refresh.current?.();
      return;
    }
    const controller = new AbortController();
    action.current = controller;
    revision.current++;
    setBusy(operation);
    try {
      const next = await runtimeService.syncWorkspaceBranch(repository, branch, upstream, operation, controller.signal);
      if (controller.signal.aborted) return;
      setStatus(next);
      if (!next || operation === "pull") {
        if (pullButton.current && document.activeElement === pullButton.current) menu?.trigger.focus({ preventScroll: true });
        setMenu(null);
      }
    } catch (cause) {
      if (controller.signal.aborted) return;
      setError(localizeError(cause));
      refresh.current?.();
    } finally {
      if (!controller.signal.aborted) {
        action.current = null;
        setBusy(null);
      }
    }
  };

  const name = branch ?? t("分离的 HEAD");
  let detail = [ahead && `↑${ahead}`, behind && `${behind}↓`].filter(Boolean).join(" ");
  if (!detail) {
    if (!branch) detail = commit ?? "";
    else if (!commit) detail = t("尚无提交");
    else if (!upstream) detail = t("无上游分支");
    else detail = ahead === 0 && behind === 0 ? t("已同步") : t("上游状态未知");
  }
  const tooltip = [
    [name, commit].filter(Boolean).join(" · "),
    upstream ? t("上游 {0} · 领先 {1} · 落后 {2}", upstream, ahead ?? "—", behind ?? "—") : detail,
    branch && defaultBranch && branch !== defaultBranch && t("默认分支 {0}", defaultBranch),
    t("查看分支状态"),
  ].filter(Boolean).join("\n");
  return <>
    <button type="button" className="workspace-details-trigger workspace-branch-trigger"
      title={menu ? undefined : tooltip} aria-label={`${name} · ${detail}`} aria-haspopup="menu" aria-expanded={Boolean(menu)}
      onClick={event => {
        if (menu) { setMenu(null); return; }
        const trigger = event.currentTarget;
        const rect = trigger.getBoundingClientRect();
        setMenu({ trigger, x: rect.left, y: rect.top });
        // Opening the menu only shows the last polled status; refreshing the
        // remote is an explicit 刷新 action so a stray click never runs Git.
      }}>
      <span className="workspace-branch-name">{name}</span>
      <span className="workspace-branch-detail">· {detail}</span>
    </button>
    {menu && <ContextMenu anchor={menu} placement="above-trigger" label={t("分支状态")} onClose={() => setMenu(null)}>
      <div className="workspace-branch-menu-summary">
        <div className="workspace-branch-menu-title">
          <strong title={name}>{name}</strong>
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
      <div className="context-menu-divider" />
      {canPull && <button ref={pullButton} type="button" role="menuitem" className="context-menu-item" data-keep-menu-open="true"
        aria-disabled={busy !== null} onClick={() => void sync("pull")}>
        <ArrowDownToLine size={14} aria-hidden="true" />
        {busy === "pull" ? t("拉取中…") : "Pull"}
      </button>}
      <button type="button" role="menuitem" className="context-menu-item" data-keep-menu-open="true"
        aria-disabled={busy !== null} onClick={() => void sync("fetch")}>
        <RefreshCw size={14} aria-hidden="true" />
        {busy === "fetch" ? t("检查中…") : t("刷新")}
      </button>
    </ContextMenu>}
  </>;
}

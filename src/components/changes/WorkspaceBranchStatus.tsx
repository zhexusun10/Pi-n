import { useEffect, useRef, useState } from "react";
import { localizeError, t } from "../../i18n";
import { runtimeService } from "../../services/runtime";
import { startVisibilityPolling } from "../../services/visibilityPolling";
import type { GitBranchStatus } from "../../types";

type Operation = "fetch" | "pull";

export function WorkspaceBranchStatus({ repository }: { repository: string }) {
  const [status, setStatus] = useState<GitBranchStatus | null>(null);
  const [offer, setOffer] = useState<Pick<GitBranchStatus, "branch" | "upstream"> | null>(null);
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
      } catch { /* The next local poll retries. */ }
      if (!controller.signal.aborted && since === revision.current) {
        setStatus(next);
        setOffer(previous => next?.behind && previous?.branch === next.branch && previous?.upstream === next.upstream ? previous : null);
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
  const showPull = Boolean(branch && upstream && behind && offer?.branch === branch && offer.upstream === upstream);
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
      setOffer(operation === "fetch" && next?.behind && next.branch === branch && next.upstream === upstream ? { branch, upstream } : null);
    } catch (cause) {
      if (controller.signal.aborted) return;
      setError(localizeError(cause));
      setOffer(null);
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
    upstream ? t("点击检查上游更新") : t("点击刷新分支状态"),
  ].filter(Boolean).join("\n");
  return <>
    <button type="button" className="workspace-details-trigger workspace-branch-trigger"
      title={tooltip} aria-label={tooltip} disabled={busy !== null} aria-busy={busy === "fetch"}
      onClick={() => void sync("fetch")}>
      <span className="workspace-branch-name">{name}</span>
      <span className="workspace-branch-detail">· {busy === "fetch" ? t("检查中…") : detail}</span>
    </button>
    {showPull && <button type="button" className="workspace-details-trigger workspace-branch-pull"
      title={t("从 {0} 拉取到 {1}", upstream, branch)} disabled={busy !== null} aria-busy={busy === "pull"}
      onClick={() => void sync("pull")}>{busy === "pull" ? t("拉取中…") : "Pull"}</button>}
    {error && <span role="alert" className="workspace-branch-error" title={error}>{error}</span>}
  </>;
}

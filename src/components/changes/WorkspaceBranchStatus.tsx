import { useEffect, useRef, useState } from "react";
import { t } from "../../i18n";
import { runtimeService } from "../../services/runtime";
import { startVisibilityPolling } from "../../services/visibilityPolling";
import type { GitBranchStatus } from "../../types";

export function WorkspaceBranchStatus({ repository }: { repository: string }) {
  const [status, setStatus] = useState<GitBranchStatus | null>(null);
  const refresh = useRef<() => void>(undefined);
  useEffect(() => {
    const controller = new AbortController();
    const polling = startVisibilityPolling(async () => {
      try {
        const result = await runtimeService.repositoryStatus(repository, controller.signal, true);
        if (!controller.signal.aborted) setStatus(result.branchStatus ?? null);
      } catch {
        if (!controller.signal.aborted) setStatus(null);
      }
      return 60_000;
    });
    refresh.current = polling.wake;
    window.addEventListener("focus", polling.wake);
    return () => {
      window.removeEventListener("focus", polling.wake);
      controller.abort();
      polling();
      refresh.current = undefined;
    };
  }, [repository]);

  if (!status) return null;
  const { branch, upstream, ahead, behind, commit, defaultBranch } = status;
  const name = branch ?? t("分离的 HEAD");
  const counts = [ahead && `↑${ahead}`, behind && `↓${behind}`].filter(Boolean).join(" ");
  let detail = counts;
  if (!detail) {
    if (!branch) detail = commit ?? "";
    else if (!commit) detail = t("尚无提交");
    else if (!upstream) detail = t("无上游分支");
    else detail = ahead === 0 && behind === 0 ? t("已同步") : t("上游状态未知");
  }
  const offDefault = branch && defaultBranch && branch !== defaultBranch;
  const tone = behind || !branch ? "warning" : ahead || offDefault ? "info" : undefined;
  const tooltip = [
    [name, commit].filter(Boolean).join(" · "),
    upstream ? t("上游 {0} · 领先 {1} · 落后 {2}", upstream, ahead ?? "—", behind ?? "—") : detail,
    offDefault && t("默认分支 {0}", defaultBranch),
    t("点击刷新分支状态"),
  ].filter(Boolean).join("\n");
  return (
    <button type="button" className="workspace-details-trigger workspace-branch-trigger" data-tone={tone}
      title={tooltip} aria-label={tooltip} onClick={() => refresh.current?.()}>
      <span className="workspace-branch-name">{name}</span>
      <span className="workspace-branch-detail">{counts ? detail : `· ${detail}`}</span>
    </button>
  );
}

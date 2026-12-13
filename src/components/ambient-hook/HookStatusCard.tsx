import { useContext, useRef, useState, type ReactNode } from "react";
import { ArrowUp, ArrowUpRight, CircleAlert, CircleCheck, Files, History, LoaderCircle, Pause, Pencil, Play, Radio } from "lucide-react";
import { locale, t } from "../../i18n";
import type { HookActivity, HookArtifacts, HookListenerRuntime } from "../../services/ambientHook";
import { HOOK_GUIDE_SEPARATOR, HOOK_MESSAGE_PREFIX } from "../../services/ambientHookMessage";
import { ComposerModels } from "../../services/composerCommands";
import { runtimeService } from "../../services/runtime";

interface Props {
  group: HookArtifacts;
  repository: string;
  runId: string;
  working: boolean;
  locked: boolean;
  stale: boolean;
  refresh: () => void;
  children: ReactNode;
}

const statusLabels = {
  active: "已启用", degraded: "部分功能异常", paused: "已暂停", finished: "已完成", invalid: "配置有误",
  inactive: "未启用", pending: "等待激活", creating: "正在创建", stale: "状态未知",
};
const outcomes = {
  accepted: "处理中", submitted: "已发送至对话", ignored: "已跳过，未唤醒 Agent",
  completed: "脚本已完成", failed: "处理失败", unknown: "结果未知",
};

function listenerWarning(item: HookListenerRuntime) {
  const zh = locale === "zh-CN";
  const prefix = (zh ? "监听器 " : "Listener ") + (item.index + 1) + (zh ? "：" : ": ");
  if (item.issue === "restart-failed") return prefix + (zh ? "重启失败，正在重试。" : "Restart failed. Retrying.");
  if (item.state === "restarting") return prefix + (zh ? "程序已退出，正在重启。" : "Process exited. Restarting.");
  switch (item.issue) {
    case "invalid-line": return prefix + (zh ? "输出格式错误。每行需为一个 JSON 事件，最大 64 KiB。" : "Invalid output. Write one JSON event per line, up to 64 KiB.");
    case "reserved": return prefix + (zh ? "外部事件的 id 和 type 不能以 pi: 开头。" : "External event IDs and types cannot start with pi:.");
    case "id-conflict": return prefix + (zh ? "不同内容使用了同一事件 ID。" : "An event ID was reused for different content.");
    case "rejected": return prefix + (zh ? "事件被拒绝，请检查 id、type 和 payload。" : "Event rejected. Check id, type and payload.");
    case "stdout-closed":
    case "read-failed": return prefix + (zh ? "无法继续读取标准输出。" : "Cannot read further events from stdout.");
    default: return null;
  }
}

function Activity({ item, openRun }: { item: HookActivity; openRun?: (id: string) => void }) {
  const time = item.at != null ? new Date(item.at * 1000) : null;
  const text = t(outcomes[item.status] ?? outcomes.unknown);
  const id = item.runId;
  return <div className="ambient-hook-receipt" data-outcome={item.status}>
    {time && <time dateTime={time.toISOString()} title={time.toLocaleString(locale)}>
      {time.toLocaleString(locale, { year: time.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
        month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })}
    </time>}
    {id && openRun && item.status === "submitted"
      ? <button type="button" onClick={() => openRun(id)}>{text}<ArrowUpRight size={13} /></button>
      : <span>{text}{item.status === "failed" && item.error ? ` · ${item.error}` : ""}</span>}
  </div>;
}

export function HookStatusCard({ group, repository, runId, working, locked, stale, refresh, children }: Props) {
  const context = useContext(ComposerModels);
  const { id, name, activity = [], files, status } = group;
  const [panel, setPanel] = useState<"activity" | "files" | "edit" | null>(status ? null : "files");
  const [busy, setBusy] = useState<"edit" | "pause" | null>(null);
  const [error, setError] = useState("");
  const [change, setChange] = useState("");
  const editButton = useRef<HTMLButtonElement>(null);
  const paused = status === "paused";
  const finished = status === "finished";
  const warnings = !stale && (status === "active" || status === "degraded")
    ? group.listenerRuntime?.map(listenerWarning).filter(Boolean) : undefined;
  const badge = stale && !finished ? "stale" : status === "inactive" && working ? "creating" : status;
  const title = name || (status ? "Ambient Hook" : t("Ambient Hook 产物"));
  const definition = files.find(path => path.slice(group.directory.length + 1) === "hook.json");
  const toggle = (next: NonNullable<typeof panel>) => {
    setError("");
    setPanel(value => value === next ? null : next);
  };
  const togglePause = async () => {
    if (!id || busy || finished) return;
    setBusy("pause");
    setError("");
    try {
      await runtimeService.setAmbientHookPaused(repository, id, !paused);
      refresh();
    } catch {
      setError(t("未能更新 Hook 状态，请重试。"));
    } finally { setBusy(null); }
  };
  const edit = async () => {
    if (finished || locked || busy || working || !change.trim() || !definition || !context?.authorHook) return;
    setBusy("edit");
    setError("");
    try {
      // Send a follow-up to the writer, not a fresh draft. Keep the selected
      // definition unambiguous even when this conversation owns multiple Hooks.
      const prompt = HOOK_MESSAGE_PREFIX + t("修改规则：{0}", change.trim()) + HOOK_GUIDE_SEPARATOR
        + t("仅修改以下现有 Hook 及其脚本，保留其他规则。不要新建 Hook、读取 connection.json 或发送测试事件。")
        + `\nhook.json: ${definition}`
        + (paused ? locale === "zh-CN"
          ? "\n保持暂停。若检查返回 paused，按 validation 和 hint 修正配置。说明已检查的范围，勿声称已启用。"
          : "\nKeep the Hook paused. If the check reports paused, use validation and hint to fix any issues. Describe what was checked without claiming activation." : "")
        + (group.checkCommand ? `\n${t("保存后运行以下命令。invalid 时按 path 和 hint 修正原文件并重查。active 时核对事件、监听方式、处理动作和默认去向。")}\n${group.checkCommand}` : "");
      const accepted = await context.authorHook(prompt, runId, { preserveLandingDraft: true, separateWriter: false });
      if (!accepted) { setError(t("未能发送修改请求，请重试。")); return; }
      setChange("");
      setPanel(null);
    } catch { setError(t("未能发送修改请求，请重试。")); }
    finally { setBusy(null); }
  };

  return <section className="ambient-artifacts" aria-label={name ? `${t("Ambient Hook 产物")} · ${name}` : t("Ambient Hook 产物")}>
    <div className="ambient-hook-summary">
      <span className="ambient-hook-mark"><Radio size={18} /></span>
      <div className="ambient-hook-overview">
        <div className="ambient-hook-title">
          <strong title={title} dir="auto">{title}</strong>
          {badge && <span className="ambient-hook-status" data-status={badge} role="status">
            {finished ? <CircleCheck size={12} /> : badge === "invalid" || badge === "degraded" ? <CircleAlert size={12} /> : <i />}
            {t(statusLabels[badge])}
          </span>}
        </div>
        {finished ? <p>{locale === "zh-CN"
          ? "此 Hook 不再接收事件。如需重新运行，请新建 Hook。"
          : "This Hook no longer accepts events. Create a new Hook to run it again."}</p>
          : group.error ? <p className="ambient-hook-problem">{group.error}</p>
          : activity.length ? <Activity item={activity[0]} openRun={context?.openHookRun} />
          : status && !warnings?.length && <p>{paused ? t("已停止接收新事件。") : status === "active" ? t("暂无触发记录")
            : badge === "creating" ? t("等待写入文件…") : status === "pending" ? t("正在检查配置…") : t("尚未生成配置文件。")}</p>}
        {warnings?.map(text => <p className="ambient-hook-warning" key={text} role="status">{text}</p>)}
      </div>
    </div>
    <div className="ambient-hook-actions">
      {activity.length > 0 && <button type="button" aria-expanded={panel === "activity"} disabled={!!busy} onClick={() => toggle("activity")}>
        <History size={14} />{t("最近活动")}
      </button>}
      <button type="button" aria-expanded={panel === "files"} disabled={!!busy} onClick={() => toggle("files")}>
        <Files size={14} />{files.length === 1 ? t("1 个文件") : t("{0} 个文件", files.length)}
      </button>
      {!finished && <div className="ambient-hook-controls">
        {id && definition && context?.authorHook && <button type="button" ref={editButton} aria-expanded={panel === "edit"}
          disabled={locked || !!busy || working} onClick={() => toggle("edit")}><Pencil size={14} />{t("修改规则")}</button>}
        {id && (status === "active" || status === "degraded" || paused) && <button type="button" disabled={locked || !!busy}
          onClick={togglePause} title={paused ? t("恢复接收新事件") : t("停止接收新事件，不中断已开始的任务")}>
          {busy === "pause" ? <LoaderCircle size={14} className="spin" /> : paused ? <Play size={14} /> : <Pause size={14} />}
          {paused ? t("恢复") : t("暂停")}
        </button>}
      </div>}
    </div>
    {panel === "files" && children}
    {panel === "activity" && <ol className="ambient-hook-history">
      {activity.map((item, i) => <li key={i}>
        <code title={item.event ?? undefined}>{item.event}</code>
        <Activity item={item} openRun={context?.openHookRun} />
      </li>)}
    </ol>}
    {!finished && panel === "edit" && definition && <form className="ambient-hook-edit" onSubmit={event => { event.preventDefault(); void edit(); }}>
      <textarea rows={2} autoFocus aria-label={t("修改规则")} placeholder={t("例如：只在工作日通知我。")}
        value={change} onChange={event => setChange(event.target.value)} disabled={!!busy}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing || event.keyCode === 229) return;
          if (event.key === "Escape") { event.stopPropagation(); toggle("edit"); editButton.current?.focus(); }
          if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) { event.preventDefault(); void edit(); }
        }} />
      <button type="submit" className="primary" aria-label={t("发送修改请求")} disabled={locked || !!busy || working || !change.trim()}>
        {busy === "edit" ? <LoaderCircle size={15} className="spin" /> : <ArrowUp size={16} />}
      </button>
    </form>}
    {!finished && error && <p role="alert">{error}</p>}
  </section>;
}

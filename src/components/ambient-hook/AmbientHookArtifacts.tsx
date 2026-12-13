import { useContext, useEffect, useMemo, useState } from "react";
import { Check, Copy, FileCode2, FileJson2, Folder } from "lucide-react";
import { t } from "../../i18n";
import type { HookArtifacts } from "../../services/ambientHook";
import { authoredHookId } from "../../services/ambientHookMessage";
import { ComposerModels } from "../../services/composerCommands";
import { copyTextToClipboard } from "../../services/externalLink";
import { runtimeService } from "../../services/runtime";
import { subscribeHookActivity, subscribeRuntimeEventsStatus } from "../../services/runtimeEvents";
import type { ChatMessage } from "../../types";
import { HookStatusCard } from "./HookStatusCard";
import "./ambient-hook.css";

interface Props {
  turns: readonly { userMessage: ChatMessage; steerMessages?: ChatMessage[] }[];
  repository: string;
  runId: string;
  locked: boolean;
  working: boolean;
}

// The localized draft's definition line survives reloads, edits and the transition
// from a provisional Direct to its real Run. Only consider the active branch's user
// turns, not tool examples, the draft's "current" binding or a woken conversation.
function writerHookIds(turns: Props["turns"]) {
  const ids = new Set<string>();
  for (const turn of turns) {
    for (const message of [turn.userMessage, ...(turn.steerMessages ?? [])]) {
      const id = message.role === "user" && authoredHookId(message.text);
      if (id) ids.add(id);
    }
  }
  return [...ids].reverse().join(",");
}

export function AmbientHookArtifacts({ turns, ...props }: Props) {
  const supported = useContext(ComposerModels)?.supportsAmbientHooks;
  const ids = useMemo(() => supported && writerHookIds(turns), [supported, turns]);
  return ids && props.repository ? <HookCards key={`${props.repository}:${ids}`} {...props} ids={ids} /> : null;
}

function HookCards({ repository, ids, working, runId, locked }: Omit<Props, "turns"> & { ids: string }) {
  const [groups, setGroups] = useState<HookArtifacts[]>([]);
  const [failed, setFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const refresh = () => setRevision(value => value + 1);
  useEffect(() => {
    const controller = new AbortController();
    const hookIds = ids.split(",");
    let timer: ReturnType<typeof setTimeout> | undefined;
    let loading = false, dirty = false, checks = 0;
    const scheduleActivity = () => {
      if (dirty) return;
      dirty = true;
      clearTimeout(timer);
      if (!loading) timer = setTimeout(load, 180);
    };
    const load = async () => {
      if (loading) { dirty = true; return; }
      clearTimeout(timer);
      dirty = false;
      loading = true;
      let pending = false;
      try {
        const result = await runtimeService.ambientHookArtifacts(repository, hookIds, controller.signal);
        if (controller.signal.aborted) return;
        setGroups(result);
        setFailed(false);
        pending = result.some(group => group.status === "pending" || group.activity?.some(item => item.status === "accepted"));
      } catch {
        if (controller.signal.aborted) return;
        setFailed(true);
      }
      loading = false;
      // A receipt may finish during this read. Coalesce bursts, and only poll
      // while writing or briefly awaiting activation on a disconnected backend.
      if (dirty) timer = setTimeout(load, 180);
      else if (working || (pending && checks++ < 3)) timer = setTimeout(load, working ? 2500 : 1200);
      else timer = undefined;
    };
    const stopActivity = subscribeHookActivity(id => {
      if (hookIds.includes(id)) scheduleActivity();
    });
    const stopStatus = subscribeRuntimeEventsStatus(status => { if (status.connected) void load(); });
    window.addEventListener("focus", load);
    void load();
    return () => {
      controller.abort(); clearTimeout(timer); stopActivity(); stopStatus();
      window.removeEventListener("focus", load);
    };
  }, [repository, ids, working, revision]);

  return <>
    {failed && <div className="ambient-artifacts ambient-hook-read-error" role="alert">
      {t("无法读取 Hook 产物。")}<button type="button" onClick={refresh}>{t("重试")}</button>
    </div>}
    {groups.map(group => <HookStatusCard key={group.directory} group={group} working={working} runId={runId}
      repository={repository} locked={locked || failed} stale={failed} refresh={refresh}>
      <ArtifactFiles group={group} working={working} />
    </HookStatusCard>)}
  </>;
}

function ArtifactFiles({ group: { directory, files, truncated }, working }: { group: HookArtifacts; working: boolean }) {
  const [copied, setCopied] = useState("");
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(""), 1800);
    return () => clearTimeout(timer);
  }, [copied]);
  const copy = (path: string, name: string) => <button type="button" className="icon-button"
    aria-label={t("复制路径：{0}", name)} title={copied === path ? t("已复制") : t("复制路径")}
    onClick={async () => setCopied(await copyTextToClipboard(path) ? path : "failed")}>
    {copied === path ? <Check size={14} /> : <Copy size={14} />}
  </button>;
  return <div className="ambient-artifact-list">
    <div className="ambient-artifact-folder">
      <Folder size={15} />
      <code title={directory}>
        {directory.split(/(?=[/\\])/).map((part, index) => <span key={index}>{part}<wbr /></span>)}
      </code>
      {copy(directory, directory)}
    </div>
    {files.map(path => {
      const relative = path.slice(directory.length + 1);
      return <div className="ambient-artifact-file" key={path}>
        {relative === "hook.json" ? <FileJson2 size={15} /> : <FileCode2 size={15} />}
        <code title={path}>{relative}</code>{copy(path, relative)}
      </div>;
    })}
    {truncated ? <p>{t("文件较多，仅显示部分产物。")}</p> : !files.length && <p>{working ? t("等待写入文件…") : t("尚未生成文件。")}</p>}
    {copied === "failed" && <p role="alert">{t("复制失败，请检查剪贴板权限。")}</p>}
  </div>;
}

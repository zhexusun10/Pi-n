import { useContext, useEffect, useMemo, useState } from "react";
import { Check, ChevronDown, Copy, FileCode2, FileJson2, Folder, Package } from "lucide-react";
import { t } from "../../i18n";
import type { HookArtifacts } from "../../services/ambientHook";
import { authoredHookId } from "../../services/ambientHookMessage";
import { ComposerModels } from "../../services/composerCommands";
import { copyTextToClipboard } from "../../services/externalLink";
import { runtimeService } from "../../services/runtime";
import type { ChatMessage } from "../../types";
import "./ambient-hook.css";

interface Props {
  turns: readonly { userMessage: ChatMessage; steerMessages?: ChatMessage[] }[];
  repository: string;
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

export function AmbientHookArtifacts({ turns, repository, working }: Props) {
  const supported = useContext(ComposerModels)?.supportsAmbientHooks;
  const ids = useMemo(() => supported && writerHookIds(turns), [supported, turns]);
  return ids && repository ? <ArtifactCard key={`${repository}:${ids}`} repository={repository} ids={ids} working={working} /> : null;
}

function ArtifactCard({ repository, ids, working }: Omit<Props, "turns"> & { ids: string }) {
  const [groups, setGroups] = useState<HookArtifacts[]>();
  const [failed, setFailed] = useState(false);
  const [expanded, setExpanded] = useState(true);
  const [copied, setCopied] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      try {
        const result = await runtimeService.ambientHookArtifacts(repository, ids.split(","), controller.signal);
        if (controller.signal.aborted) return;
        setGroups(result);
        setFailed(false);
      } catch {
        if (controller.signal.aborted) return;
        setFailed(true);
      }
      // Refresh once more on settlement, then leave idle conversations alone.
      if (working) timer = setTimeout(load, 2500);
    };
    void load();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [repository, ids, working]);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(""), 1800);
    return () => clearTimeout(timer);
  }, [copied]);

  if (!groups?.length && !failed) return null;
  const count = groups?.reduce((sum, group) => sum + group.files.length, 0) ?? 0;
  const copy = (path: string, name: string) => <button type="button" className="icon-button"
    aria-label={t("复制路径：{0}", name)} title={copied === path ? t("已复制") : t("复制路径")}
    onClick={async () => setCopied(await copyTextToClipboard(path) ? path : "failed")}>
    {copied === path ? <Check size={14} /> : <Copy size={14} />}
  </button>;

  return <section className="ambient-artifacts" aria-label={t("Ambient Hook 产物")}>
    <button type="button" className="ambient-artifacts-toggle" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
      <Package size={16} />{t("Ambient Hook 产物")}
      <span>{count === 1 ? t("1 个文件") : t("{0} 个文件", count)}</span><ChevronDown size={14} />
    </button>
    {expanded && <div className="ambient-artifact-list">
      {groups?.map(({ directory, files, truncated }) => <div key={directory}>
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
      </div>)}
      {failed && <p role="alert">{t("无法读取 Hook 产物。")}</p>}
      {copied === "failed" && <p role="alert">{t("复制失败，请检查剪贴板权限。")}</p>}
    </div>}
  </section>;
}

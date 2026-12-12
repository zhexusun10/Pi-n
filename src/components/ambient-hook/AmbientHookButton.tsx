import { useContext, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AnimatePresence, motion, useIsPresent, useReducedMotion } from "motion/react";
import { ArrowRight, Folder, LoaderCircle, MessageSquarePlus, Radio, Reply, SlidersHorizontal, Sparkles, SquareTerminal, Workflow, X } from "lucide-react";
import { useDialogFocus } from "../../hooks/useDialogFocus";
import { t } from "../../i18n";
import type { HookDestination } from "../../services/ambientHook";
import { ComposerModels } from "../../services/composerCommands";
import { useCompileModeHidden } from "../../services/displayPreferences";
import { runtimeService } from "../../services/runtime";
import { dialogVeilMotion, largeDialogMotion } from "../modals/dialogMotion";
import { ComposerActionButton } from "../ui/prompt-input/shared";
import "./ambient-hook.css";

interface EntryProps {
  showButton: boolean;
  iconSize: number;
  command?: { description: string };
  onCommandClose: () => void;
  onCommandAccepted: () => void;
  repository?: string;
  runId?: string;
  direct: boolean;
  disabled: boolean;
}

export function AmbientHookButton({ showButton, iconSize, repository, runId, direct, disabled, command, onCommandClose, onCommandAccepted }: EntryProps) {
  const context = useContext(ComposerModels);
  const [toolbarOpen, setToolbarOpen] = useState(false);
  const open = toolbarOpen || !!command;
  const present = useIsPresent();
  const author = context?.authorHook;
  if (!context?.supportsAmbientHooks || !author) return null;
  const project = repository || context.config.repository;
  const label = t("新建 Ambient Hook");
  return <>
    <ComposerActionButton visible={showButton} type="button" className="prompt-box-icon-btn ambient-hook-trigger"
      aria-label={label} aria-haspopup="dialog" aria-expanded={open}
      aria-description={project ? undefined : t("请先在左侧工作区选择工作文件夹")}
      disabled={disabled || !project || runId?.startsWith("pending-")}
      onClick={event => { event.stopPropagation(); setToolbarOpen(true); }}>
      <Radio size={iconSize} aria-hidden="true" /><span>Ambient Hook</span>
    </ComposerActionButton>
    <AnimatePresence>
      {open && present && project && <AmbientHookDialog repository={project} runId={runId}
        direct={direct} initialDescription={command?.description ?? ""}
        onSend={async (prompt, continueCurrent) => {
          const accepted = await author(prompt, runId, { continueCurrent, preserveLandingDraft: !command || !!runId });
          if (accepted && command) onCommandAccepted();
          return accepted;
        }}
        onClose={command ? onCommandClose : () => setToolbarOpen(false)} />}
    </AnimatePresence>
  </>;
}

const targetIcons = { auto: Sparkles, direct: MessageSquarePlus, compile: Workflow, current: Reply, local: SquareTerminal, custom: SlidersHorizontal };
type Target = keyof typeof targetIcons;

function AmbientHookDialog({ repository, runId, direct, initialDescription, onSend, onClose }: {
  repository: string;
  initialDescription: string;
  runId?: string;
  direct: boolean;
  onSend: (prompt: string, continueCurrent: boolean) => boolean | Promise<boolean>;
  onClose: () => void;
}) {
  const present = useIsPresent();
  const reduceMotion = useReducedMotion();
  const titleId = useId();
  const [description, setDescription] = useState(initialDescription);
  const [target, setTarget] = useState<Target>("auto");
  const hideCompileMode = useCompileModeHidden();
  const [custom, setCustom] = useState("");
  const destination = useRef<HookDestination | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const close = () => { if (!pending.current) onClose(); };
  const dialogRef = useDialogFocus<HTMLElement>({ open: true, onClose: close, initialFocus: "textarea" });
  const targets: Record<Target, string> = {
    auto: t("按描述决定"), direct: t("新建 Direct"), compile: t("新建 Compile"),
    current: direct ? t("续接当前 Direct") : t("续接当前 Compile"),
    local: t("仅运行脚本"), custom: t("自定义"),
  };
  const targetText = target === "auto" ? "" : target === "custom" ? custom.trim()
    : target === "local" ? t("仅运行脚本，不唤醒 Agent。") : targets[target];
  const form = { description: description.trim(), target: targetText, continueCurrent: target === "current" };
  const valid = !!form.description && (target !== "custom" || !!form.target);

  const submit = async () => {
    if (pending.current || !valid || !present) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      // Reuse the allocated Hook if Direct rejects the request and the user retries.
      const draft = destination.current ?? await runtimeService.ambientHookDraft(repository, runId);
      if (form.continueCurrent && (!runId || draft.currentRunId !== runId)) throw new Error(t("会话已切换，请重试。"));
      destination.current = draft;
      const { ambientHookPrompt } = await import("../../services/ambientHook");
      if (!dialogRef.current || dialogRef.current.inert) return;
      if (await onSend(ambientHookPrompt(draft, form), form.continueCurrent)) onClose();
      else setError(t("未能创建 Hook，请检查项目和模型设置。"));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  return createPortal(
    <div className="modal-backdrop subtle-backdrop ambient-hook-backdrop" inert={!present}
      onClick={event => event.stopPropagation()}
      onMouseDown={event => { if (event.target === event.currentTarget) close(); }}>
      <motion.div className="modal-backdrop-tint" aria-hidden="true" {...dialogVeilMotion(reduceMotion)} />
      <motion.section ref={dialogRef} className="modal surface-modal ambient-hook-dialog"
        role="dialog" aria-modal="true" aria-labelledby={titleId} aria-busy={busy} tabIndex={-1} {...largeDialogMotion(reduceMotion)}>
        <header>
          <span className="ambient-hook-mark"><Radio size={19} /></span>
          <div>
            <h2 id={titleId}>{t("新建 Ambient Hook")}</h2>
            <p title={repository}><Folder size={12} /><span dir="auto">{repository}</span></p>
          </div>
          <button type="button" className="icon-button" aria-label={t("关闭弹窗")} disabled={busy} onClick={close}><X size={18} /></button>
        </header>
        <form onSubmit={event => { event.preventDefault(); event.stopPropagation(); void submit(); }}
          onKeyDown={event => {
            if (event.key === "Enter" && (event.metaKey || event.ctrlKey) && !event.nativeEvent.isComposing && event.keyCode !== 229) {
              event.preventDefault();
              event.stopPropagation();
              void submit();
            }
          }}>
          <fieldset className="ambient-hook-fields" disabled={busy}>
            <label htmlFor={`${titleId}-description`}>{t("你的想法")}</label>
            <textarea id={`${titleId}-description`} rows={5}
              placeholder={t("例如：有人邀请我审查 PR 时，帮我总结改动，指出潜在风险和需要补的测试，然后直接用 GitHub CLI 在该 PR 下回复。")}
              value={description} onChange={event => setDescription(event.target.value)} />
            <fieldset>
              <legend>{t("目标对话")}</legend>
              <div className="ambient-hook-targets">
                {(Object.keys(targets) as Target[]).map(key => {
                  if (key === "current" && !runId) return null;
                  if (key === "compile" && hideCompileMode) return null;
                  const Icon = targetIcons[key];
                  return <label key={key}>
                    <input type="radio" name="target" checked={target === key} onChange={() => setTarget(key)} />
                    <Icon size={15} aria-hidden="true" />{targets[key]}
                  </label>;
                })}
              </div>
              {target === "custom" && <textarea rows={2} aria-label={t("自定义目标对话")}
                placeholder={t("粘贴同一项目的对话 ID，或描述如何选择对话和模型。")}
                value={custom} onChange={event => setCustom(event.target.value)} />}
            </fieldset>
          </fieldset>
          {error && <p role="alert">{error}</p>}
          <footer>
            <p aria-live="polite">{form.continueCurrent ? t("由新 Direct 编写，触发后续接当前对话。")
              : direct ? t("由当前 Direct 对话编写。") : t("由新 Direct 对话编写。")}</p>
            <button type="submit" className="primary" disabled={busy || !valid}>
              {t("创建 Hook")}{busy ? <LoaderCircle size={14} className="spin" /> : <ArrowRight size={14} />}
            </button>
          </footer>
        </form>
      </motion.section>
    </div>, document.body,
  );
}

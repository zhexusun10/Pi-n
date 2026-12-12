import { useContext, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AnimatePresence, motion, useIsPresent, useReducedMotion } from "motion/react";
import { ArrowRight, FileJson2, Folder, LoaderCircle, Radio, X } from "lucide-react";
import { useDialogFocus } from "../../hooks/useDialogFocus";
import { t } from "../../i18n";
import type { HookDestination } from "../../services/ambientHook";
import { ComposerModels } from "../../services/composerCommands";
import { runtimeService } from "../../services/runtime";
import { dialogVeilMotion, largeDialogMotion } from "../modals/dialogMotion";
import "./ambient-hook.css";

interface EntryProps {
  repository?: string;
  runId?: string;
  direct: boolean;
  disabled: boolean;
}

export function AmbientHookButton({ repository, runId, direct, disabled }: EntryProps) {
  const context = useContext(ComposerModels);
  const [open, setOpen] = useState(false);
  const present = useIsPresent();
  const author = context?.authorHook;
  if (!context?.supportsAmbientHooks || !author) return null;
  const project = repository || context.config.repository;
  const label = t("新建 Ambient Hook");
  return <>
    <button type="button" className="prompt-box-icon-btn ambient-hook-trigger"
      aria-label={label} aria-haspopup="dialog" aria-expanded={open}
      title={project ? label : t("请先在左侧工作区选择工作文件夹")}
      disabled={disabled || !project || runId?.startsWith("pending-")}
      onClick={event => { event.stopPropagation(); setOpen(true); }}>
      <Radio size={17} aria-hidden="true" /><span>Ambient Hook</span>
    </button>
    <AnimatePresence>
      {open && present && project && <AmbientHookDialog repository={project} runId={runId}
        direct={direct}
        onSend={prompt => author(prompt, runId, { preserveLandingDraft: true })}
        onClose={() => setOpen(false)} />}
    </AnimatePresence>
  </>;
}

type Target = "direct" | "compile" | "current" | "local" | "custom";

function AmbientHookDialog({ repository, runId, direct, onSend, onClose }: {
  repository: string;
  runId?: string;
  direct: boolean;
  onSend: (prompt: string) => boolean | Promise<boolean>;
  onClose: () => void;
}) {
  const present = useIsPresent();
  const reduceMotion = useReducedMotion();
  const titleId = useId();
  const [trigger, setTrigger] = useState("");
  const [work, setWork] = useState("");
  const [target, setTarget] = useState<Target>("direct");
  const [custom, setCustom] = useState("");
  const [destination, setDestination] = useState<HookDestination>();
  const [prompt, setPrompt] = useState("");
  const review = !!prompt;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const close = () => { if (!pending.current || !review) onClose(); };
  const dialogRef = useDialogFocus<HTMLElement>({ open: true, onClose: close, initialFocus: "textarea" });
  const triggerRef = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    // Each step replaces the focused control. Keep keyboard navigation inside the new step.
    (review ? dialogRef.current : triggerRef.current)?.focus({ preventScroll: true });
  }, [review, dialogRef]);
  const targets: Record<Target, string> = {
    direct: t("新建 Direct"), compile: t("新建 Compile"), current: direct ? t("续接当前 Direct") : t("续接当前 Compile"),
    local: t("仅运行脚本"), custom: t("自定义"),
  };
  const targetText = target === "custom" ? custom.trim() : target === "local" ? t("仅运行脚本，不唤醒 Agent。") : targets[target];
  const form = { trigger: trigger.trim(), work: work.trim(), target: targetText };
  const valid = !!(form.trigger && form.work && form.target);

  const submit = async () => {
    if (pending.current || !valid || !present) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      if (review) {
        if (await onSend(prompt)) onClose();
        else setError(t("未能发送 Hook 草稿，请检查项目和模型设置。"));
        return;
      }
      // Preview allocates one destination. Going back to edit must not register another Hook.
      const draft = destination ?? await runtimeService.ambientHookDraft(repository, runId);
      if (target === "current" && draft.currentRunId !== runId) throw new Error(t("会话已切换，请重试。"));
      setDestination(draft);
      const { ambientHookPrompt } = await import("../../services/ambientHook");
      setPrompt(ambientHookPrompt(draft, form));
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
            <h2 id={titleId}>{review ? t("预览 Ambient Hook") : t("新建 Ambient Hook")}</h2>
            <p title={repository}><Folder size={12} /><span dir="auto">{repository}</span></p>
          </div>
          <button type="button" className="icon-button" aria-label={t("关闭弹窗")} disabled={review && busy} onClick={close}><X size={18} /></button>
        </header>
        <form onSubmit={event => { event.preventDefault(); void submit(); }}>
          {review && destination ? <div className="ambient-hook-review">
            <dl>
              <dt>{t("触发条件")}</dt><dd>{form.trigger}</dd>
              <dt>{t("执行内容")}</dt><dd>{form.work}</dd>
              <dt>{t("目标对话")}</dt><dd>{form.target}</dd>
            </dl>
            <p><FileJson2 size={15} /><code>{destination.definitionPath}</code></p>
            <details><summary>{t("查看完整提示词")}</summary><pre tabIndex={0}>{prompt}</pre></details>
          </div> : <fieldset className="ambient-hook-fields" disabled={busy}>
            <div>
              <label htmlFor={`${titleId}-trigger`}>{t("触发条件")}</label>
              {!trigger && !work && <button type="button" onClick={() => {
                setTrigger(t("每 5 分钟用 gh 检查这个仓库，发现新的 PR 审查邀请时触发。"));
                setWork(t("列出值得关注的改动和缺少的测试，不要在 GitHub 上发表评论。"));
                setTarget("direct");
                triggerRef.current?.focus();
              }}>{t("填入示例")}</button>}
            </div>
            <textarea ref={triggerRef} id={`${titleId}-trigger`} rows={2} placeholder={t("例如：每当这个项目中的对话执行失败时")}
              value={trigger} onChange={event => setTrigger(event.target.value)} />
            <label htmlFor={`${titleId}-work`}>{t("执行内容")}</label>
            <textarea id={`${titleId}-work`} rows={3} placeholder={t("例如：读取失败日志，分析原因并给出修复建议。")}
              value={work} onChange={event => setWork(event.target.value)} />
            <fieldset>
              <legend>{t("目标对话")}</legend>
              <div className="ambient-hook-targets">
                {(Object.keys(targets) as Target[]).map(key => (key !== "current" || runId) && <label key={key}>
                  <input type="radio" name="target" checked={target === key} onChange={() => setTarget(key)} />
                  {targets[key]}
                </label>)}
              </div>
              {target === "custom" && <textarea rows={2} aria-label={t("自定义目标对话")}
                placeholder={t("粘贴同一项目的对话 ID，或描述如何选择对话和模型。")}
                value={custom} onChange={event => setCustom(event.target.value)} />}
            </fieldset>
          </fieldset>}
          {error && <p role="alert">{error}</p>}
          <footer>
            <p>{direct ? t("由当前 Direct 编写，保存 hook.json 后生效。") : t("将在新 Direct 中编写，保存 hook.json 后生效。")}</p>
            {review && <button type="button" className="secondary" disabled={busy}
              onClick={() => { setPrompt(""); setError(""); }}>{t("返回修改")}</button>}
            <button type="submit" className="primary" disabled={busy || !valid}>
              {review ? t("发送给 Direct") : t("预览草稿")}{busy ? <LoaderCircle size={14} className="spin" /> : <ArrowRight size={14} />}
            </button>
          </footer>
        </form>
      </motion.section>
    </div>, document.body,
  );
}

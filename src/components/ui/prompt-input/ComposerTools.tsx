import { useContext, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { flushSync } from "react-dom";
import { AnimatePresence, useIsPresent } from "motion/react";
import { Paperclip, Plus, Radio, TerminalSquare } from "lucide-react";
import { useWorkspaceTerminalControl } from "../../../hooks/useWorkspaceTerminals";
import { t } from "../../../i18n";
import { ComposerModels } from "../../../services/composerCommands";
import { useComposerButtons } from "../../../services/displayPreferences";
import { AmbientHookDialog } from "../../ambient-hook/AmbientHookDialog";
import { ComposerActionButton } from "./shared";

interface Tool {
  id: "attachment" | "terminal" | "hook";
  label: string;
  name?: string;
  icon: typeof Plus;
  disabled: boolean;
  run: () => void;
}

interface Props {
  repository?: string;
  runId?: string;
  direct: boolean;
  allowHook: boolean;
  disabled: boolean;
  verifying: boolean;
  compact: boolean;
  onAttach: () => void;
}

export function ComposerTools({ repository, runId, direct, allowHook, disabled, verifying, compact, onAttach }: Props) {
  const buttons = useComposerButtons();
  const terminal = useWorkspaceTerminalControl();
  const models = useContext(ComposerModels);
  const present = useIsPresent();
  const [expanded, setExpanded] = useState(false);
  const pill = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menuId = useId();
  const [hookOpen, setHookOpen] = useState(false);
  const project = repository || models?.config.repository;
  const author = models?.authorHook;
  const showHook = buttons.ambientHook && allowHook && models?.supportsAmbientHooks && !!author;
  const showTerminal = buttons.terminal && terminal?.supported;
  const terminalLabel = terminal?.active ? t("最小化终端") : terminal?.running ? t("恢复终端") : t("打开终端");
  const size = compact ? 16 : 18;

  const actions: Tool[] = [];
  if (buttons.attachment) actions.push({
    id: "attachment", label: t("附件"), name: t("添加文本、代码或图片附件"),
    icon: Paperclip, disabled, run: onAttach,
  });
  if (showTerminal) actions.push({
    id: "terminal", label: terminalLabel, icon: TerminalSquare,
    disabled: terminal.disabled, run: terminal.onToggle,
  });
  if (showHook) actions.push({
    id: "hook", label: "Ambient Hook", name: t("新建 Ambient Hook"), icon: Radio,
    disabled: disabled || verifying || !project || !!runId?.startsWith("pending-"),
    run: () => setHookOpen(true),
  });
  const showMenu = actions.length > 0;
  const open = expanded && present && showMenu;
  const closeToTrigger = () => {
    flushSync(() => setExpanded(false));
    trigger.current?.focus({ preventScroll: true });
  };

  useLayoutEffect(() => {
    if (!open) return;
    const first = pill.current?.querySelector<HTMLElement>('[role="menuitem"]:enabled');
    (first ?? pill.current)?.focus({ preventScroll: true });
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !pill.current?.contains(event.target)) setExpanded(false);
    };
    document.addEventListener("pointerdown", outside, true);
    return () => document.removeEventListener("pointerdown", outside, true);
  }, [open]);

  return <div className="prompt-box-left-actions" data-terminal-pinned={showTerminal && terminal.running && !open || undefined}>
    {showMenu && <div ref={pill} className="composer-tools-pill" data-expanded={open || undefined}
      style={{ "--tool-count": actions.length } as CSSProperties} tabIndex={-1}
      onBlur={event => {
        if (open && !event.currentTarget.contains(event.relatedTarget)) setExpanded(false);
      }}
      onKeyDown={event => {
        if (!open) return;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          closeToTrigger();
          return;
        }
        if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
        event.preventDefault();
        const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:enabled'));
        const at = items.indexOf(document.activeElement as HTMLButtonElement);
        const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
          : (at + (event.key === "ArrowLeft" ? -1 : 1) + items.length) % items.length;
        items[next]?.focus();
      }}>
      <button ref={trigger} type="button" className="prompt-box-icon-btn composer-tools-trigger"
        aria-label={t("输入框工具")} aria-haspopup="menu" aria-controls={open ? menuId : undefined}
        aria-expanded={open} tabIndex={open ? -1 : 0} aria-hidden={open || undefined}
        data-testid="composer-tools" onClick={event => { event.stopPropagation(); setExpanded(true); }}>
        <Plus size={size} />
      </button>
      <div id={menuId} className="composer-tool-items" role={open ? "menu" : undefined}
        aria-orientation={open ? "horizontal" : undefined} aria-label={open ? t("输入框工具") : undefined}>
        {actions.map(({ id, label, name, icon: Icon, disabled: unavailable, run }, index) => {
          const isTerminal = id === "terminal";
          const pinned = isTerminal && terminal?.running && !open;
          return <button key={id} type="button" role={open ? "menuitem" : undefined} inert={!open && !pinned}
            className={pinned ? `prompt-box-terminal-btn has-session${terminal.active ? " is-active" : ""}` : undefined}
            style={{ "--tool-index": index } as CSSProperties}
            aria-label={name ?? label} aria-pressed={pinned ? terminal.active : undefined}
            title={pinned ? label : undefined} disabled={unavailable}
            data-terminal={isTerminal || undefined} data-pinned={pinned || undefined}
            data-testid={pinned ? "composer-terminal-toggle" : open && isTerminal ? "composer-terminal-action" : undefined}
            onClick={event => {
              event.stopPropagation();
              if (isTerminal) {
                // Admit the session and collapse the pill in one render so the
                // same button and SVG travel with the moving composer.
                run();
                setExpanded(false);
              } else {
                closeToTrigger();
                run();
              }
            }}>
            <Icon size={id === "hook" ? size + 2 : size} aria-hidden="true" />
            {open && <span aria-hidden="true" className="composer-tool-tip">{label}</span>}
            {pinned && <span className="prompt-box-terminal-dot" aria-hidden="true" />}
          </button>;
        })}
      </div>
    </div>}
    {terminal && <ComposerActionButton visible={terminal.running && !showTerminal} type="button" transition={{ duration: 0.18, ease: "easeOut" }}
      className={`prompt-box-icon-btn prompt-box-terminal-btn has-session${terminal.active ? " is-active" : ""}`}
      aria-label={terminalLabel} title={terminalLabel} aria-pressed={terminal.active}
      data-testid="composer-terminal-toggle" disabled={terminal.disabled}
      onClick={event => { event.stopPropagation(); terminal.onToggle(); }}>
      <TerminalSquare size={size} /><span className="prompt-box-terminal-dot" aria-hidden="true" />
    </ComposerActionButton>}
    <AnimatePresence>
      {hookOpen && present && project && author && <AmbientHookDialog repository={project} runId={runId} direct={direct}
        onSend={prompt => author(prompt, runId, { separateWriter: true, preserveLandingDraft: true })}
        onClose={() => setHookOpen(false)} />}
    </AnimatePresence>
  </div>;
}

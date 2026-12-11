import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { Columns2, TerminalSquare, Trash2 } from "lucide-react";
import { t } from "../../i18n";
import type { WorkspaceTerminalDock, WorkspaceTerminalEntry } from "../../hooks/useWorkspaceTerminals";

// Center the rail's icons under the 24px add button, inset 14px from the right.
const ICON_RAIL_WIDTH = 1 + 14 * 2 + 24; // Includes the rail's left border.
const COMPACT_BELOW = 90;
const MIN_PANE_WIDTH = 160;

interface Props {
  dock: WorkspaceTerminalDock;
  visible: boolean;
  onSelect: (entry: WorkspaceTerminalEntry) => void;
  onSplit: (entry: WorkspaceTerminalEntry) => void;
  onClose: (entry: WorkspaceTerminalEntry) => void;
}

export function TerminalSessionSidebar({ dock, visible, onSelect, onSplit, onClose }: Props) {
  const listRef = useRef<HTMLElement>(null);
  const selectedRef = useRef<HTMLButtonElement>(null);
  const listId = useId();
  const showList = dock.tabs.length > 1;
  const [bodyWidth, setBodyWidth] = useState(0);
  const [preferredWidth, setPreferredWidth] = useState<number | null>(null);
  const drag = useRef<{ id: number; x: number; width: number } | null>(null);

  useLayoutEffect(() => {
    const body = listRef.current?.parentElement;
    if (!showList || !visible || !body) return;
    const measure = () => { if (body.clientWidth > 0) setBodyWidth(body.clientWidth); };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(body);
    return () => { observer.disconnect(); drag.current = null; };
  }, [showList, visible]);

  useLayoutEffect(() => {
    if (visible) selectedRef.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [visible, showList, dock.selected]);

  if (!showList) return null;
  const maxWidth = Math.max(ICON_RAIL_WIDTH, Math.min(Math.floor(bodyWidth * 0.55), bodyWidth - MIN_PANE_WIDTH));
  const clamp = (value: number) => Math.max(ICON_RAIL_WIDTH, Math.min(maxWidth, Math.round(value)));
  const defaultWidth = Math.max(145, Math.min(225, bodyWidth * 0.22));
  const width = clamp(preferredWidth ?? defaultWidth);
  const compact = width < COMPACT_BELOW;

  const resizeWithKeys = (event: KeyboardEvent<HTMLDivElement>) => {
    let next: number;
    switch (event.key) {
      case "ArrowLeft": next = width + 16; break;
      case "ArrowRight": next = width - 16; break;
      case "Home": next = ICON_RAIL_WIDTH; break;
      case "End": next = maxWidth; break;
      default: return;
    }
    event.preventDefault();
    setPreferredWidth(clamp(next));
  };

  const moveFocus = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const count = dock.tabs.length;
    let next: number;
    switch (event.key) {
      case "ArrowUp": next = (index + count - 1) % count; break;
      case "ArrowDown": next = (index + 1) % count; break;
      case "Home": next = 0; break;
      case "End": next = count - 1; break;
      default: return;
    }
    event.preventDefault();
    listRef.current?.querySelectorAll<HTMLButtonElement>(".workspace-terminal-session")[next]?.focus();
  };

  return (
    <>
      <div role="separator" tabIndex={0} className="workspace-terminal-sidebar-divider"
        aria-orientation="vertical" aria-label={t("调整终端列表宽度")} aria-controls={listId}
        aria-valuemin={ICON_RAIL_WIDTH} aria-valuemax={maxWidth} aria-valuenow={width}
        title={t("拖动调整宽度，双击恢复默认宽度")}
        onKeyDown={resizeWithKeys} onDoubleClick={() => setPreferredWidth(null)}
        onPointerDown={event => {
          if (!event.isPrimary || event.button !== 0) return;
          event.preventDefault();
          event.currentTarget.focus({ preventScroll: true });
          event.currentTarget.setPointerCapture(event.pointerId);
          drag.current = { id: event.pointerId, x: event.clientX, width };
        }}
        onPointerMove={event => {
          const start = drag.current;
          if (start?.id === event.pointerId) setPreferredWidth(clamp(start.width + start.x - event.clientX));
        }}
        onLostPointerCapture={() => { drag.current = null; }} />
      <aside ref={listRef} id={listId} className={`workspace-terminal-sidebar${compact ? " is-compact" : ""}`}
        style={{ flexBasis: width }} aria-label={t("终端列表")}>
        {dock.tabs.map((tab, i) => {
          const selected = dock.selected === tab.number;
          const label = tab.shell || t("终端");
          const grouped = tab.group === dock.tabs[i - 1]?.group || tab.group === dock.tabs[i + 1]?.group;
          return (
            <div key={tab.number} className={`workspace-terminal-row${selected ? " is-selected" : ""}${grouped ? " is-grouped" : ""}`}>
              <button type="button" className="workspace-terminal-session" ref={selected ? selectedRef : undefined}
                aria-label={label} aria-pressed={selected} aria-controls={`terminal-panel-${tab.instanceId}`} title={`${label} · ${tab.workspacePath}`}
                onClick={() => onSelect(tab)} onKeyDown={event => moveFocus(event, i)}
                onAuxClick={event => { if (event.button === 1) { event.preventDefault(); onClose(tab); } }}>
                <TerminalSquare size={14} aria-hidden="true" />{!compact && <span>{label}</span>}
              </button>
              {!compact && (
                <div className="workspace-terminal-row-actions">
                  <button type="button" onClick={() => onSplit(tab)} aria-label={t("拆分终端")} title={t("拆分终端")}>
                    <Columns2 size={14} aria-hidden="true" />
                  </button>
                  <button type="button" onClick={() => onClose(tab)} aria-label={t("删除终端")} title={t("删除终端")}>
                    <Trash2 size={14} aria-hidden="true" />
                  </button>
                </div>
              )}
            </div>
          );
        })}
      </aside>
    </>
  );
}

import { useCallback, useId, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEventHandler, type ReactNode } from "react";
import { t } from "../../i18n";
import { readStorageString, STORAGE_KEYS, writeStorageString } from "../../services/appStorage";

const MIN_WIDTH = 240;
const COLLAPSE_AT = 80;

function readWidth() {
  const width = Number(readStorageString(STORAGE_KEYS.sidebarWidth));
  return Number.isFinite(width) && width >= MIN_WIDTH ? width : null;
}

// Chromium can treat a fast resize as a fling and swallow the next tap, even
// with touch-action: none. React's passive touch handlers can't cancel it.
function preventResizeFling(edge: HTMLDivElement | null) {
  if (!edge) return;
  const prevent = (event: TouchEvent) => { if (event.cancelable) event.preventDefault(); };
  edge.addEventListener("touchmove", prevent, { passive: false });
  return () => edge.removeEventListener("touchmove", prevent);
}

type Props = {
  collapsed: boolean;
  onToggle: () => void;
  onKeyDown: KeyboardEventHandler<HTMLElement>;
  children: ReactNode;
};

// Keep pointer updates local to the frame, not the workspace and conversation lists.
export function SidebarFrame({ collapsed, onToggle, onKeyDown, children }: Props) {
  const id = useId();
  const [preferredWidth, setPreferredWidth] = useState(readWidth);
  const [preview, setPreview] = useState<number | null>(null);
  const drag = useRef<{ id: number; x: number; width: number; max: number } | null>(null);
  const width = preview ?? preferredWidth;

  const save = (value: number | null) => {
    setPreferredWidth(value);
    writeStorageString(STORAGE_KEYS.sidebarWidth, value === null ? "" : String(value));
  };
  const cancelDrag = useCallback(() => {
    drag.current = null;
    setPreview(null);
  }, []);

  // Auto-collapse can remove the captured divider before it receives lostpointercapture.
  useLayoutEffect(() => {
    if (collapsed) cancelDrag();
  }, [collapsed, cancelDrag]);

  return (
    <aside className={`sidebar${collapsed ? " is-collapsed" : ""}${preview !== null ? " is-resizing" : ""}`}
      aria-label={t("侧边栏")}
      style={{
        "--sidebar-preferred-width": width === null ? undefined : `${Math.max(MIN_WIDTH, width)}px`,
        width: collapsed ? 0 : preview ?? undefined,
      } as CSSProperties}>
      {collapsed ? (
        <button type="button" className="sidebar-edge sidebar-expand" tabIndex={-1} aria-label={t("展开侧边栏")}
          aria-controls={id} aria-expanded={false} onPointerDown={event => event.preventDefault()} onClick={onToggle} />
      ) : (
        <div ref={preventResizeFling} className="sidebar-edge sidebar-resizer" role="separator" aria-orientation="vertical"
          aria-label={t("调整侧边栏宽度")} aria-controls={id}
          onDoubleClick={() => save(null)}
          onPointerDown={event => {
            if (!event.isPrimary || event.button !== 0 || drag.current) return;
            event.preventDefault();
            event.currentTarget.setPointerCapture(event.pointerId);
            const panel = event.currentTarget.parentElement!;
            drag.current = {
              id: event.pointerId, x: event.clientX, width: panel.getBoundingClientRect().width,
              max: parseFloat(getComputedStyle(panel).maxWidth),
            };
          }}
          onPointerMove={event => {
            const start = drag.current;
            if (start?.id !== event.pointerId) return;
            // Slide the intact panel offscreen below its readable minimum. Keep
            // capturing until release so reversing the drag always works.
            const next = start.width + event.clientX - start.x;
            setPreview(next <= COLLAPSE_AT ? 0 : Math.min(start.max, Math.round(next)));
          }}
          onPointerUp={event => {
            const start = drag.current;
            if (start?.id !== event.pointerId) return;
            const next = start.width + event.clientX - start.x;
            cancelDrag();
            if (next <= COLLAPSE_AT) onToggle();
            else if (Math.abs(next - start.width) > 2) {
              // Returning to the system maximum restores automatic sizing on future window changes.
              save(next >= start.max - 1 ? null : Math.max(MIN_WIDTH, Math.round(next)));
            }
          }}
          onLostPointerCapture={event => {
            if (drag.current?.id === event.pointerId) cancelDrag();
          }} />
      )}
      <div className="sidebar-content" id={id} inert={collapsed} onKeyDown={onKeyDown}>{children}</div>
    </aside>
  );
}

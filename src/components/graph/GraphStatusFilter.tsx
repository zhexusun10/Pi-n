import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { Check, ChevronDown } from "lucide-react";
import { t } from "../../i18n";
import type { GraphFilter } from "../../lib/graphInspection";

const statuses: Array<{ value: GraphFilter; label: string }> = [
  { value: "all", label: t("全部状态") },
  { value: "running", label: t("执行中") },
  { value: "awaiting_approval", label: t("等待审批") },
  { value: "failed", label: t("失败") },
  { value: "completed", label: t("已完成") },
];

export function GraphStatusFilter({ value, onChange }: { value: GraphFilter; onChange: (value: GraphFilter) => void }) {
  const root = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const listId = useId();
  const valueId = useId();
  const [active, setActive] = useState<number | null>(null);
  const open = active !== null;
  const selected = statuses.findIndex(status => status.value === value);

  useEffect(() => {
    if (!open) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setActive(null);
    };
    document.addEventListener("pointerdown", dismiss, true);
    return () => document.removeEventListener("pointerdown", dismiss, true);
  }, [open]);

  useLayoutEffect(() => {
    if (active !== null) list.current?.children[active]?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const choose = (index: number) => {
    onChange(statuses[index].value);
    setActive(null);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    switch (event.key) {
      case "ArrowDown":
      case "ArrowUp": {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setActive(current => current === null ? selected : Math.max(0, Math.min(statuses.length - 1, current + step)));
        break;
      }
      case "Home":
      case "End":
        event.preventDefault();
        setActive(event.key === "Home" ? 0 : statuses.length - 1);
        break;
      case "Escape":
        if (!open) return;
        event.preventDefault();
        event.stopPropagation();
        setActive(null);
        break;
      case "Enter":
      case " ":
        if (active === null) return;
        event.preventDefault();
        choose(active);
        break;
    }
  };
  const label = t("状态筛选");

  return <div className="graph-status-filter" ref={root} data-open={open}>
    <button type="button" role="combobox" className="graph-status-trigger"
      aria-label={label} aria-describedby={valueId} aria-expanded={open} aria-controls={listId}
      aria-activedescendant={open ? `${listId}-${active}` : undefined}
      onBlur={() => setActive(null)} onKeyDown={onKeyDown}
      onClick={event => {
        event.currentTarget.focus({ preventScroll: true });
        setActive(open ? null : selected);
      }}>
      <span id={valueId}>{statuses[selected].label}</span>
      <ChevronDown className="graph-status-chevron" size={13} aria-hidden="true" />
    </button>
    <div ref={list} id={listId} className="graph-status-list" role="listbox" aria-label={label} inert={!open}
      onMouseDown={event => event.preventDefault()}>
      {statuses.map((status, index) => <div key={status.value} id={`${listId}-${index}`} role="option"
        aria-selected={index === selected} data-active={index === active}
        className="graph-status-option" onClick={() => choose(index)}>
        <span>{status.label}</span>
        {index === selected && <Check size={13} aria-hidden="true" />}
      </div>)}
    </div>
  </div>;
}

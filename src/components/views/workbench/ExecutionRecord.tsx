import { t } from "../../../i18n";
import type { MouseEventHandler } from "react";
import type { Execution } from "../../../types";
import { ExecutionTiming } from "../../ExecutionTiming";

export function ExecutionRecordHeader({ execution, expanded, onToggle, placeholder = false }: {
  execution: Execution;
  expanded: boolean;
  onToggle?: MouseEventHandler<HTMLButtonElement>;
  placeholder?: boolean;
}) {
  return <button
    type="button"
    className="session-label session-label-toggle"
    aria-expanded={placeholder ? undefined : expanded}
    aria-hidden={placeholder || undefined}
    disabled={placeholder}
    onClick={onToggle}
    style={{
      cursor: "pointer", userSelect: "none", display: "flex", alignItems: "center", justifyContent: "space-between",
      visibility: placeholder ? "hidden" : undefined
    }}
  >
    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
      <span className={`status-badge ${execution.status}`}>
        {execution.status.charAt(0).toUpperCase() + execution.status.slice(1)}
      </span>
      <span style={{ fontSize: 13, fontWeight: 500 }}>{t("#{0} 尝试", execution.attempt || 1)}</span>
      <ExecutionTiming execution={execution} />
    </div>
    <span style={{ fontSize: 12, opacity: 0.65, marginLeft: "auto" }}>
      {expanded ? t("点击收起执行记录") : t("点击展开执行记录")}
    </span>
  </button>;
}

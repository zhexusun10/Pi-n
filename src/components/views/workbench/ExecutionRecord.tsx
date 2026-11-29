import { t, localizeError } from "../../../i18n";
import React, { useRef, useState, useEffect, useCallback, useMemo } from "react";
import { Execution, Status } from "../../../types";
import { copyTextToClipboard } from "../../../services/externalLink";
import { ExecutionTiming } from "../../ExecutionTiming";
import { statusText } from "../../graph/TaskNode";

/** Node failures can carry multi-line backend/stderr detail; keep it readable
 * and copyable instead of collapsing it into a single opaque line. */
export function NodeErrorPanel({ error, paused }: { error: string; paused?: boolean }) {
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    };
  }, []);
  const detail = useMemo(() => localizeError(error), [error]);
  const copy = useCallback(() => {
    void copyTextToClipboard(detail).then((ok) => {
      if (!ok || !mountedRef.current) return;
      setCopied(true);
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
      copyTimerRef.current = setTimeout(() => {
        if (mountedRef.current) setCopied(false);
      }, 1500);
    }).catch(() => {});
  }, [detail]);
  return (
    <div className={`node-error${paused ? " paused" : ""}`} style={{ marginTop: 12 }}>
      <div className="node-error-head">
        <span>{t("执行失败")}</span>
        <button type="button" className="node-error-copy" onClick={copy}>
          {copied ? t("已复制") : t("复制错误")}
        </button>
      </div>
      <pre className="node-error-detail">{detail}</pre>
    </div>
  );
}

export function ExecutionRecordHeader({ execution, expanded, onToggle, placeholder = false }: {
  execution: Execution;
  expanded: boolean;
  onToggle?: React.MouseEventHandler<HTMLButtonElement>;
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
        {statusText[execution.status as Status] ?? execution.status}
      </span>
      <span style={{ fontSize: 13, fontWeight: 500 }}>{t("#{0} 尝试", execution.attempt || 1)}</span>
      <ExecutionTiming execution={execution} />
    </div>
    <span style={{ fontSize: 12, opacity: 0.65, marginLeft: "auto" }}>
      {expanded ? t("点击收起执行记录") : t("点击展开执行记录")}
    </span>
  </button>;
}

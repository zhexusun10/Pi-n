import type { TranscriptItem } from "../types";

/** Nest visible child cards without changing the flat parser state. A page can
 * start midway through a script, so its result may follow the first child. */
export function groupCodeModeCalls(rows: TranscriptItem[], starts = new Map<string, number>()) {
  if (!rows.some(row => row.type === "tool_call" && row.parentToolCallId)) return { rows, starts };

  const boundaries = new Set(starts.values());
  const children = new Map<number, TranscriptItem[]>();
  const nested = new Set<number>();
  const calls = new Map<string, number>();
  for (let start = 0; start < rows.length;) {
    let end = start;
    calls.clear();
    while (end < rows.length) {
      const row = rows[end];
      if (end > start && (boundaries.has(end) || row.role === "user" || row.type === "divider")) break;
      // A repeated ID, even on another type of tool, is not a safe parent.
      if (row.type === "tool_call" && row.toolCallId) {
        calls.set(row.toolCallId, calls.has(row.toolCallId) ? -1 : end);
      }
      end++;
    }
    for (let index = start; index < end; index++) {
      const row = rows[index];
      if (row.type !== "tool_call" || !row.parentToolCallId || row.toolName === "codemode") continue;
      const parentIndex = calls.get(row.parentToolCallId);
      if (parentIndex === undefined || parentIndex < 0) continue;
      const parent = rows[parentIndex];
      if (parent.toolName !== "codemode" || parent.parentToolCallId || parent.codeModeChildren ||
          parent.source !== row.source || parent.executionId !== row.executionId) continue;
      const group = children.get(parentIndex);
      if (group) group.push(row);
      else children.set(parentIndex, [row]);
      nested.add(index);
    }
    start = end;
  }

  if (!nested.size) return { rows, starts };
  const visible: TranscriptItem[] = [];
  const offsets = new Map<number, number>();
  for (let index = 0; index < rows.length; index++) {
    if (boundaries.has(index)) offsets.set(index, visible.length);
    if (nested.has(index)) continue;
    const group = children.get(index);
    visible.push(group ? { ...rows[index], codeModeChildren: group } : rows[index]);
  }
  offsets.set(rows.length, visible.length);
  return {
    rows: visible,
    starts: starts.size ? new Map([...starts].map(([source, index]) => [source, offsets.get(index) ?? index])) : starts,
  };
}

export function hasCallIssue(child: TranscriptItem) {
  return Boolean(child.isError || child.status === "error" || child.status === "interrupted" ||
    (typeof child.exitCode === "number" && child.exitCode !== 0));
}

/** A script can be finished while a background command is still running.
 * A historical page can also have the total but only some of its child events. */
export function codeModeActivity(item: TranscriptItem) {
  const children = item.codeModeChildren ?? [];
  let running = 0;
  let issues = 0;
  for (const child of children) {
    if (child.status === "running") running++;
    else if (hasCallIssue(child)) issues++;
  }
  return {
    total: Math.max(item.codeModeCalls?.total ?? 0, children.length),
    failed: Math.max(item.codeModeCalls?.failed ?? 0, issues),
    running,
  };
}

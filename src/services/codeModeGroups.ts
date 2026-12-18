import type { TranscriptItem } from "../types";
import { truncateToolArgs } from "./toolOutput";

/** Pi saves only a bounded call record in a session, without successful tool
 * results. Never infer file changes or manufacture output from that record. */
export function recordedNestedTools(parent: string, record: unknown): TranscriptItem[] | undefined {
  if (!parent || !record || typeof record !== "object" || !("calls" in record) || !Array.isArray(record.calls)) return;
  const calls = new Map<string, TranscriptItem>();
  for (const call of record.calls.slice(0, 256)) {
    if (typeof call?.id !== "string" || !call.id || call.id === parent || typeof call.name !== "string") continue;
    const args = truncateToolArgs(call.arguments);
    calls.set(call.id, {
      type: "tool_call", id: call.id, toolCallId: call.id, parentToolCallId: parent,
      toolName: call.name, args: args.args,
      argsTruncated: !!(args.truncated || call.argsTruncated || call.argumentsBytes),
      status: call.status === "ok" ? "success" : call.status === "error" ? "error" : "interrupted",
      durationMs: typeof call.durationMs === "number" ? call.durationMs : undefined,
      result: typeof call.error === "string" ? call.error : undefined,
    });
  }
  return calls.size ? [...calls.values()] : undefined;
}

function withCallIssues(script: TranscriptItem, children: TranscriptItem[]) {
  const summary = script.codeModeCalls;
  if (!summary?.issues?.length) return children;
  // A cancelled call can still emit a terminal event after the script ended.
  // Never add placeholders once the full set of direct calls is present.
  let missing = summary.total - children.filter(child => child.parentToolCallId === script.toolCallId).length;
  if (missing <= 0) return children;
  const merged = children.slice();
  for (const issue of summary.issues) {
    if (!missing) break;
    const id = `${script.toolCallId}/?/${issue.index}`;
    if (children.some(child => child.id === id)) continue;
    merged.splice(issue.index, 0, {
      type: "tool_call", id, toolCallId: id, parentToolCallId: script.toolCallId,
      toolName: issue.name, status: issue.status === "error" ? "error" : "interrupted",
      result: issue.error, durationMs: issue.durationMs,
    });
    missing--;
  }
  return merged;
}

/** Nest visible child cards without changing the flat parser state. A page can
 * start midway through a script, so its result may follow the first child. */
export function groupCodeModeCalls(rows: TranscriptItem[], starts = new Map<string, number>()) {
  if (!rows.some(row => row.type === "tool_call" && (row.parentToolCallId || row.codeModeCalls?.issues?.length))) return { rows, starts };

  const boundaries = new Set(starts.values());
  const children = new Map<number, Map<string, TranscriptItem>>();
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
    // Resolve the entire parent chain before grouping. In a result-only tail
    // a grandchild can precede its parent. Walk outwards only from known roots
    // so cycles and orphaned chains stay visible as ordinary cards.
    const owners = new Map<string, number>();
    const descendants = new Map<string, string[]>();
    for (let index = start; index < end; index++) {
      const parent = rows[index];
      if (!parent.toolCallId || calls.get(parent.toolCallId) !== index) continue;
      if (parent.parentToolCallId && parent.toolName !== "codemode") {
        const ids = descendants.get(parent.parentToolCallId) ?? [];
        ids.push(parent.toolCallId);
        descendants.set(parent.parentToolCallId, ids);
        continue;
      }
      if (parent.toolName !== "codemode" || parent.parentToolCallId) continue;
      owners.set(parent.toolCallId, index);
      if (parent.codeModeCalls?.issues?.length) {
        children.set(index, new Map(parent.codeModeChildren?.map(child => [child.id, child])));
      }
      for (const recorded of parent.codeModeChildren ?? []) {
        if (!calls.has(recorded.id)) owners.set(recorded.id, index);
      }
    }
    // Map iteration visits newly inserted descendants in turn.
    for (const [id, owner] of owners) {
      for (const child of descendants.get(id) ?? []) {
        const row = rows[calls.get(child)!];
        if (rows[owner].source === row.source && rows[owner].executionId === row.executionId) owners.set(child, owner);
      }
    }
    for (let index = start; index < end; index++) {
      const row = rows[index];
      if (row.type !== "tool_call" || !row.parentToolCallId || row.toolName === "codemode") continue;
      const parentIndex = owners.get(row.parentToolCallId);
      if (parentIndex === undefined) continue;
      const parent = rows[parentIndex];
      if (parent.source !== row.source || parent.executionId !== row.executionId) continue;
      if (row.toolCallId && calls.get(row.toolCallId) !== index) continue;
      const group = children.get(parentIndex) ?? new Map(parent.codeModeChildren?.map(child => [child.id, child]));
      // Prefer actual results and ranges. A validation failure may carry
      // its measured duration only in the session record.
      const key = row.toolCallId ?? row.id;
      const receipt = group.get(key);
      group.set(key, receipt ? {
        ...row,
        durationMs: row.durationMs ?? receipt.durationMs,
        ...(row.result === undefined ? { status: receipt.status, result: receipt.result } : {}),
        ...(receipt.args && !Object.keys(row.args ?? {}).length
          ? { args: receipt.args, argsTruncated: receipt.argsTruncated } : {}),
      } : row);
      children.set(parentIndex, group);
      nested.add(index);
    }
    start = end;
  }

  if (!children.size) return { rows, starts };
  const visible: TranscriptItem[] = [];
  const offsets = new Map<number, number>();
  for (let index = 0; index < rows.length; index++) {
    if (boundaries.has(index)) offsets.set(index, visible.length);
    if (nested.has(index)) continue;
    const group = children.get(index);
    visible.push(group ? { ...rows[index], codeModeChildren: withCallIssues(rows[index], [...group.values()]) } : rows[index]);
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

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

/** Nest visible child cards without changing the flat parser state. A page can
 * start midway through a script, so its result may follow the first child. */
export function groupCodeModeCalls(rows: TranscriptItem[], starts = new Map<string, number>()) {
  if (!rows.some(row => row.type === "tool_call" && row.parentToolCallId)) return { rows, starts };

  const boundaries = new Set(starts.values());
  const children = new Map<number, Map<string, TranscriptItem>>();
  const nested = new Set<number>();
  const calls = new Map<string, number>();
  // A steer can split a running script from calls it starts later. Only
  // explicitly backgrounded scripts cross a user turn, never a revision.
  const background = new Map<string, number>();
  for (let start = 0; start < rows.length;) {
    if (boundaries.has(start) || rows[start].type === "divider") background.clear();
    let end = start;
    calls.clear();
    while (end < rows.length) {
      const row = rows[end];
      if (end > start && (boundaries.has(end) || row.role === "user" || row.type === "divider")) break;
      // A repeated ID, even on another type of tool, is not a safe parent.
      if (row.type === "tool_call" && row.toolCallId) {
        background.delete(row.toolCallId);
        calls.set(row.toolCallId, calls.has(row.toolCallId) ? -1 : end);
      }
      end++;
    }
    // Pi's bounded session record belongs to the root script, even for
    // indirect calls. A live child can also parent another tool call.
    const owners = new Map<string, number>();
    for (let index = start; index < end; index++) {
      const parent = rows[index];
      if (parent.toolName !== "codemode" || !parent.toolCallId || calls.get(parent.toolCallId) !== index) continue;
      if (parent.backgroundScript) background.set(parent.toolCallId, index);
      for (const recorded of parent.codeModeChildren ?? []) {
        if (!calls.has(recorded.id)) owners.set(recorded.id, index);
      }
    }
    for (let index = start; index < end; index++) {
      const row = rows[index];
      if (row.type !== "tool_call" || !row.parentToolCallId || row.toolName === "codemode") continue;
      const parentIndex = owners.get(row.parentToolCallId) ?? calls.get(row.parentToolCallId) ?? background.get(row.parentToolCallId);
      if (parentIndex === undefined || parentIndex < 0) continue;
      const parent = rows[parentIndex];
      if (parent.toolName !== "codemode" || parent.parentToolCallId ||
          parent.source !== row.source || parent.executionId !== row.executionId) continue;
      if (row.toolCallId && calls.get(row.toolCallId) !== index) continue;
      if (row.toolCallId) {
        owners.set(row.toolCallId, parentIndex);
        if (parent.backgroundScript) background.set(row.toolCallId, parentIndex);
      }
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

  if (!nested.size) return { rows, starts };
  const visible: TranscriptItem[] = [];
  const offsets = new Map<number, number>();
  for (let index = 0; index < rows.length; index++) {
    if (boundaries.has(index)) offsets.set(index, visible.length);
    if (nested.has(index)) continue;
    const group = children.get(index);
    visible.push(group ? { ...rows[index], codeModeChildren: [...group.values()] } : rows[index]);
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

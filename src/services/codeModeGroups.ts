import type { TranscriptItem } from "../types";
import { truncateToolArgs } from "./toolOutput";

/** Pi saves only a bounded call record in a session, without successful tool
 * results. Never infer file changes or manufacture output from that record. */
export function recordedNestedTools(message: {
  toolCallId: string; toolName?: string; nestedCalls?: unknown; details?: { backgroundStatus?: string };
}): TranscriptItem[] | undefined {
  const { toolCallId: parent, nestedCalls: record } = message;
  if (!parent || !record || typeof record !== "object" || !("calls" in record) || !Array.isArray(record.calls)) return;
  const launch = message.toolName === "codemode" && message.details?.backgroundStatus === "launched";
  const calls = new Map<string, TranscriptItem>();
  for (const call of record.calls.slice(0, 256)) {
    if (typeof call?.id !== "string" || !call.id || call.id === parent || typeof call.name !== "string") continue;
    // Pi snapshots a background script at launch. Unfinished calls are not
    // interruptions, but a fork may end here with real errors already known.
    if (launch && call.status === "unfinished") continue;
    const args = truncateToolArgs(call.arguments);
    const directParent = call.id.startsWith(parent + "/") ? call.id.slice(0, call.id.lastIndexOf("/")) : parent;
    calls.set(call.id, {
      type: "tool_call", id: call.id, toolCallId: call.id, parentToolCallId: directParent,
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
  // A fork's complete terminal report includes the direct failures already
  // seen at launch. Replace only snapshot rows, never live execution results.
  if (script.backgroundScript && script.codeModeChildren && summary.issues.length === summary.failed) {
    const snapshot = new Set(script.codeModeChildren);
    children = children.filter(child => !snapshot.has(child) || child.parentToolCallId !== script.toolCallId ||
      child.status !== "error");
  }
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

/** Resolve complete parent chains before rendering or settling a turn. A
 * result-only page may contain a grandchild before both its ancestors. */
export function codeModeOwners(rows: TranscriptItem[], boundaries?: ReadonlySet<number>) {
  const nested = new Map<number, number>();
  const resolve = (start: number, end: number, acrossTurns: boolean) => {
    if (end - start < 2) return;
    const calls = new Map<string, number>();
    for (let index = start; index < end; index++) {
      const row = rows[index];
      // A repeated ID, even on another type of tool, is not a safe parent.
      if (row.type === "tool_call" && row.toolCallId) {
        calls.set(row.toolCallId, calls.has(row.toolCallId) ? -1 : index);
      }
    }
    const owners = new Map<string, number>();
    const descendants = new Map<string, number[]>();
    for (let index = start; index < end; index++) {
      const row = rows[index];
      if (row.type !== "tool_call" || (row.toolCallId && calls.get(row.toolCallId) !== index)) continue;
      if (row.parentToolCallId && row.toolName !== "codemode") {
        const children = descendants.get(row.parentToolCallId) ?? [];
        children.push(index);
        descendants.set(row.parentToolCallId, children);
      } else if (row.toolName === "codemode" && row.toolCallId && !row.parentToolCallId &&
                 (!acrossTurns || row.backgroundScript)) {
        owners.set(row.toolCallId, index);
        for (const recorded of row.codeModeChildren ?? []) {
          if (!calls.has(recorded.id)) owners.set(recorded.id, index);
        }
      }
    }
    // Map iteration visits newly inserted descendants in turn. Cycles and
    // orphaned chains are never reached from a known root.
    for (const [id, owner] of owners) {
      for (const index of descendants.get(id) ?? []) {
        const row = rows[index];
        if (rows[owner].source !== row.source || rows[owner].executionId !== row.executionId) continue;
        nested.set(index, owner);
        if (row.toolCallId) owners.set(row.toolCallId, owner);
      }
    }
  };

  // Keep IDs local to each user turn. Only explicitly backgrounded scripts
  // can reach across a steer, and never across a revision or divider.
  let turn = 0, revision = 0, hasBackground = false;
  for (let index = 0; index <= rows.length; index++) {
    const row = rows[index];
    const boundary = !row || boundaries?.has(index) || row.type === "divider";
    if (boundary || row.role === "user") {
      resolve(turn, index, false);
      if (boundary) {
        if (hasBackground && revision < turn) resolve(revision, index, true);
        revision = index;
        hasBackground = false;
      }
      turn = index;
    }
    if (row?.backgroundScript) hasBackground = true;
  }
  return nested;
}

export function isActiveCodeModeScript(item: TranscriptItem) {
  return item.backgroundScript === true && item.status === "background";
}

/** Nest visible child cards without changing the flat parser state. */
export function groupCodeModeCalls(rows: TranscriptItem[], starts = new Map<string, number>()) {
  if (!rows.some(row => row.type === "tool_call" && (row.parentToolCallId || row.codeModeCalls?.issues?.length))) return { rows, starts };

  const boundaries = new Set(starts.values());
  const nested = codeModeOwners(rows, boundaries);
  const children = new Map<number, Map<string, TranscriptItem>>();
  for (let index = 0; index < rows.length; index++) {
    const row = rows[index];
    const parentIndex = nested.get(index);
    if (parentIndex === undefined) {
      if (row.codeModeCalls?.issues?.length && !children.has(index)) {
        children.set(index, new Map(row.codeModeChildren?.map(child => [child.id, child])));
      }
      continue;
    }
    const parent = rows[parentIndex];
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

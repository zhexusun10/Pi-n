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

/** Group only at display time. The parser, file evidence and range hydration
 * keep each execution as an independently addressable row. A partial page
 * without its script must still show the tools that have already arrived. */
export function nestedToolGroups(rows: TranscriptItem[], starts: Map<string, number>) {
  const children = new Set<TranscriptItem>();
  const parents = new Map<TranscriptItem, TranscriptItem>();
  if (!rows.some(item => item.parentToolCallId)) return { children, parents };

  const boundaries = new Set(starts.values());
  const scripts = new Map<string, TranscriptItem>();
  const grouped = new Map<TranscriptItem, Map<string, TranscriptItem>>();
  // A retained tail may contain the end of the parent after its children.
  let segment = 0;
  const key = (row: TranscriptItem, id: string) => JSON.stringify([segment, row.source, row.executionId, id]);
  for (const [index, item] of rows.entries()) {
    if (boundaries.has(index)) segment++;
    if (item.type === "tool_call" && item.toolCallId && (item.toolName === "codemode" || item.nestedTools?.length)) {
      scripts.set(key(item, item.toolCallId), item);
      // The snapshot belongs to the root call, including tools reached indirectly.
      for (const tool of item.nestedTools ?? []) scripts.set(key(item, tool.id), item);
    }
  }
  segment = 0;
  for (const [index, item] of rows.entries()) {
    if (boundaries.has(index)) segment++;
    if (!item.parentToolCallId || !item.toolCallId || item.type !== "tool_call" || item.toolName === "codemode") continue;
    const script = scripts.get(key(item, item.parentToolCallId));
    if (!script || script === item) continue;
    scripts.set(key(item, item.toolCallId), script);
    const tools = grouped.get(script) ?? new Map(script.nestedTools?.map(tool => [tool.id, tool]));
    // Prefer actual results and ranges. A validation failure can have a
    // measured duration only in the receipt, even when the error text arrived.
    const receipt = tools.get(item.toolCallId);
    tools.set(item.toolCallId, receipt ? {
      ...item,
      durationMs: item.durationMs ?? receipt.durationMs,
      ...(item.result === undefined ? { status: receipt.status, result: receipt.result } : {}),
      ...(receipt.args && !Object.keys(item.args ?? {}).length
        ? { args: receipt.args, argsTruncated: receipt.argsTruncated } : {}),
    } : item);
    grouped.set(script, tools);
    children.add(item);
  }
  for (const [script, tools] of grouped) parents.set(script, { ...script, nestedTools: [...tools.values()] });
  return { children, parents };
}

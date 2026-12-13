import type { TranscriptItem } from "../types";
import { parseTimestampMs } from "./transcriptNotices";
import { splitThinkingTagDelta } from "./thinkingTranscript";

/** Immutable tail update: completed history retains its object identities. */
export function appendItemDelta(
  previous: TranscriptItem[], type: "thinking" | "text", delta: string, running = true,
): TranscriptItem[] {
  if (!delta) return previous;
  const next = previous.slice();
  const last = previous.at(-1);
  // A user turn is authored text: assistant deltas must start a new row instead
  // of growing the steer bubble they were queued behind.
  if (last && last.type === type && last.role !== "user" &&
      (type === "thinking" ? last.status === "running" : !last.reply)) {
    next[next.length - 1] = { ...last, content: (last.content || "") + delta,
      ...(type === "thinking" ? { status: running ? "running" : "success" } : {}) };
  } else {
    if (last?.type === "thinking" && last.status === "running") next[next.length - 1] = { ...last, status: "success" };
    next.push({ id: `${type}_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`,
      type, role: "assistant", content: delta, status: running ? "running" : "success", timestamp: Date.now() });
  }
  return next;
}

/** Attach Pi's text-only reply to its last visible block, never to a tool
 * preamble. The parser owns `items`; live React callers pass a private copy. */
export function markAssistantReply(
  items: TranscriptItem[], start: number,
  message: { timestamp?: number; durationMs?: number; stopReason?: string; content: { type: string }[] },
  fullText: string, { executionId, entryId, receivedAt }: { executionId?: string; entryId?: string; receivedAt?: unknown },
) {
  if (!fullText || ["toolUse", "aborted", "error"].includes(message.stopReason ?? "") ||
      message.content.some(part => part?.type === "toolCall")) return;
  // A streamed reasoning card may reappear inside the final text. Retain
  // literal tag examples in Markdown when no such card was split out.
  const inline = /^\s*<(?:think|thought)>/.test(fullText) ||
    (/<(?:think|thought)>/.test(fullText) && items.slice(start).some(row => row.type === "thinking" && row.thinkingContentIndex == null));
  const text = (inline ? splitThinkingTagDelta(fullText, false).textChunk : fullText).trim();
  if (!text) return;
  const timestamp = Number.isSafeInteger(message.timestamp) ? message.timestamp : undefined;
  const checkpoint = entryId || timestamp !== undefined ? { executionId, entryId, timestamp } : undefined;
  // Pi's timestamp identifies the request start, not the end of the answer.
  // On older logs use the recorded message_end or session entry, never replay time.
  const duration = message.durationMs;
  const completedAt = timestamp !== undefined && duration !== undefined && Number.isFinite(duration) && duration >= 0
    ? timestamp + duration : parseTimestampMs(receivedAt) || undefined;
  for (let index = items.length - 1; index >= start; index--) {
    const row = items[index];
    if (row.type !== "text" || row.role !== "assistant" || !row.content?.trim() || row.rawOutput) continue;
    items[index] = { ...row, reply: { text, checkpoint, completedAt } };
    break;
  }
}

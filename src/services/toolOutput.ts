import type { TranscriptItem } from "../types";

/** Display-only limit. Agent tool results and saved Pi sessions are not trimmed. */
export const TOOL_OUTPUT_PREVIEW_BYTES = 100 * 1024;
const ELLIPSIS = "\n...";

interface ResultDetails {
  truncation?: { truncated?: boolean };
  backgroundStatus?: unknown;
  jobId?: unknown;
}

/** A log path alone also appears in background receipts and complete results. */
export function toolResultTruncated(details: ResultDetails | undefined, text: string): boolean {
  return details?.truncation?.truncated ??
    (text.includes("[Showing lines") || text.includes("[Showing last ") || text.includes("[Output truncated") ||
      (text.includes("[Line 1 is ") && text.includes("Full output:")));
}

/** Legacy sessions may only have the plugin's original launch receipt text. */
export function toolResultStatus(
  toolName: string, details: ResultDetails | undefined, text: string, failed: boolean,
): NonNullable<TranscriptItem["status"]> {
  if (toolName === "bash") {
    if (details?.backgroundStatus === "stopped") return "interrupted";
    if (details?.backgroundStatus === "failed") return "error";
    const receipt = details?.backgroundStatus === "launched" ||
      (typeof details?.jobId === "string" && details.jobId.length > 0) ||
      (!details?.backgroundStatus && text.startsWith("Started background bash job ") && text.includes("\nFull output: "));
    if (!failed && receipt) return "background";
  }
  return failed ? "error" : "success";
}

/** Scan only the bounded prefix, without encoding/copying a giant whole string. */
export function truncateToolText(text: string): { text: string; truncated: boolean } {
  let bytes = 0, end = 0, previewEnd = 0;
  while (end < text.length) {
    const point = text.codePointAt(end)!;
    const size = point <= 0x7f ? 1 : point <= 0x7ff ? 2 : point <= 0xffff ? 3 : 4;
    if (bytes + size > TOOL_OUTPUT_PREVIEW_BYTES) break;
    bytes += size;
    end += point > 0xffff ? 2 : 1;
    if (bytes <= TOOL_OUTPUT_PREVIEW_BYTES - ELLIPSIS.length) previewEnd = end;
  }
  return end === text.length ? { text, truncated: false }
    : { text: text.slice(0, previewEnd) + ELLIPSIS, truncated: true };
}

/** Match the protocol's text-block joining, but never join unbounded results. */
export function toolOutputPreview(content: unknown): { text: string; truncated: boolean } {
  if (typeof content === "string") return truncateToolText(content);
  if (!Array.isArray(content)) return { text: "", truncated: false };
  const parts: string[] = [];
  // One extra code unit guarantees the byte limiter can detect truncation.
  let remaining = TOOL_OUTPUT_PREVIEW_BYTES + 1;
  for (const part of content) {
    if (part?.type !== "text") continue;
    if (parts.length) { parts.push("\n"); remaining--; }
    if (remaining <= 0) break;
    const text = typeof part.text === "string" ? part.text : "";
    parts.push(text.slice(0, remaining));
    remaining -= Math.min(text.length, remaining);
    if (remaining === 0) break;
  }
  return truncateToolText(parts.join(""));
}

/**
 * `write`/`edit` arguments carry whole file bodies, so a tool card's argument
 * tree can be megabytes even when its result is bounded. Keep a preview of each
 * string value; JSON shape, keys and small values stay intact so the card can
 * still explain what the tool was asked to do. Returns the input untouched when
 * nothing needed cutting (identity matters for memoized rows).
 */
export function truncateToolArgs<T extends Record<string, unknown> | undefined>(args: T):
  { args: T; truncated: boolean } {
  if (!args || typeof args !== "object") return { args, truncated: false };
  let truncated = false;
  // Return original containers when nothing below changed, so memoized rows keep
  // their identity and small arguments allocate nothing.
  const bound = (value: unknown): unknown => {
    if (typeof value === "string") {
      const preview = truncateToolText(value);
      if (!preview.truncated) return value;
      truncated = true;
      return preview.text;
    }
    if (Array.isArray(value)) {
      let next = value;
      for (let index = 0; index < value.length; index++) {
        const boundedItem = bound(value[index]);
        if (boundedItem === value[index]) continue;
        if (next === value) next = value.slice();
        next[index] = boundedItem;
      }
      return next;
    }
    if (value && typeof value === "object") {
      const original = value as Record<string, unknown>;
      let next = original;
      for (const key of Object.keys(original)) {
        const boundedItem = bound(original[key]);
        if (boundedItem === original[key]) continue;
        // Spread preserves literal __proto__ keys as own data properties.
        // Copy only changed containers; unchanged argument subtrees stay shared.
        if (next === original) next = { ...original };
        next[key] = boundedItem;
      }
      return next;
    }
    return value;
  };
  const bounded = bound(args) as T;
  return truncated ? { args: bounded, truncated } : { args, truncated: false };
}

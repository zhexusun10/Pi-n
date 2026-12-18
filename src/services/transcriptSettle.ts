import type { TranscriptItem } from "../types";

export function isExecutingBackgroundBash(item: TranscriptItem): boolean {
  return item.toolName === "bash" && item.toolPhase === "executing" && item.args?.background === true;
}

/**
 * Background tools can deliver a result after agent_settled or a follow-up
 * prompt. Only an execution boundary closes every remaining spinner.
 */
export function settleInterruptedItems(items: TranscriptItem[], boundary: "turn" | "execution" = "execution"): TranscriptItem[] {
  const activeScripts = new Set<string>();
  if (boundary === "turn") {
    for (const item of items) {
      if (!item.toolCallId) continue;
      if ((item.backgroundScript && item.status === "background") ||
          (item.parentToolCallId && activeScripts.has(item.parentToolCallId))) activeScripts.add(item.toolCallId);
    }
  }
  const interrupted = (item: TranscriptItem) => boundary === "execution"
    ? item.status === "running" || (item.backgroundScript && item.status === "background")
    : item.status === "running" && !isExecutingBackgroundBash(item) &&
      !(item.parentToolCallId && activeScripts.has(item.parentToolCallId));
  if (!items.some(interrupted)) return items;
  return items.map(item => interrupted(item) ? { ...item, status: "interrupted" as const } : item);
}

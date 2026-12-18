import type { TranscriptItem } from "../types";

export function isExecutingBackgroundBash(item: TranscriptItem): boolean {
  return item.toolName === "bash" && (item.toolPhase === "backgrounded" ||
    (item.toolPhase === "executing" && item.args?.background === true));
}

/**
 * Background Bash can deliver a result after agent_settled or a follow-up
 * prompt. Only an execution boundary closes every remaining spinner.
 */
export function settleInterruptedItems(items: TranscriptItem[], boundary: "turn" | "execution" = "execution"): TranscriptItem[] {
  const interrupted = (item: TranscriptItem) => item.status === "running" &&
    (boundary === "execution" || !isExecutingBackgroundBash(item));
  if (!items.some(interrupted)) return items;
  return items.map(item => interrupted(item) ? { ...item, status: "interrupted" as const } : item);
}

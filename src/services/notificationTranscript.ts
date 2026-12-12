import type { TranscriptItem } from "../types";
import { parseTranscriptChunkLines, type ParseTranscriptChunkState } from "./transcriptParser";

/** Read only the final visible assistant reply from a notification tail. */
export function extractLastAssistantTextFromTranscript(content: string, leadingFragment = false): string {
  if (!content || !content.trim()) return "";
  const lines = content.split("\n");
  const items: TranscriptItem[] = [];
  const pendingTools = new Map<string, TranscriptItem>();
  const state: ParseTranscriptChunkState = {
    source: "notify",
    byteOffset: 0,
    leadingFragment,
    inTagThinking: false,
    inFinalResponse: false,
    finalResponseSuppressed: false,
    seenFirstUser: false,
    pendingUserStart: false,
    assistantStartIndex: 0,
    userMessageStarts: new Set(),
    compacting: false,
  };
  const parsed = parseTranscriptChunkLines(lines, items, pendingTools, state, {
    showUserTurns: false,
    skipFirstUser: true,
  });
  for (let i = parsed.currentItems.length - 1; i >= 0; i -= 1) {
    const item = parsed.currentItems[i];
    if (
      item.type === "text" &&
      item.role === "assistant" &&
      !item.isError &&
      item.status !== "error" &&
      typeof item.content === "string" &&
      item.content.trim()
    ) {
      return item.content.trim();
    }
  }
  return "";
}

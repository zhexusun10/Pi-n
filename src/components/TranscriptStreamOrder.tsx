import { createContext, useCallback, useContext, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { TranscriptCatchUp } from "../hooks/useTranscriptCatchUp";
import type { TranscriptItem } from "../types";
import { STREAM_FADE_MS } from "./MarkdownRenderer";
import { ReplyActions } from "./ReplyActions";
import { StreamingAssistantBubble } from "./views/ChatBubbles";

const HoldThinking = createContext<((id: string) => () => void) | null>(null);
const none: ReadonlySet<string> = new Set();
const WaitingReplies = createContext(none);

// Scope the ordering to one transcript, including cards inside open summaries.
// Register while live, before the last thinking delta and the first text can
// arrive in the same React update. Only the start/end affect other rows.
export function useThinkingProgress(id: string | undefined, expanded: boolean, active: boolean, text: string) {
  const hold = useContext(HoldThinking);
  const catchUp = useContext(TranscriptCatchUp);
  const release = useRef<(() => void) | null>(null);
  const previous = useRef(text);
  const fadeEnd = useRef(0);
  useLayoutEffect(() => () => {
    release.current?.();
    release.current = null;
    fadeEnd.current = 0;
  }, [hold, id, expanded]);
  useLayoutEffect(() => {
    const changed = previous.current !== text;
    previous.current = text;
    if (!expanded || !id || !hold) return;
    if (active) release.current ??= hold(id);
    if (!release.current) return;
    // Only wait out a fade on newly committed text, never a fixed delay from
    // thinking_end. Folding, unmounting and reduced motion skip the wait.
    if (changed) fadeEnd.current = performance.now() + STREAM_FADE_MS;
    if (active) return;
    const finish = () => { release.current?.(); release.current = null; };
    const remaining = fadeEnd.current - performance.now();
    if (catchUp || remaining <= 0 || document.hidden || window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      finish();
      return;
    }
    const timer = setTimeout(finish, remaining);
    return () => clearTimeout(timer);
  }, [active, expanded, id, hold, text, catchUp]);
}

export function TranscriptStreamOrder({ items, children }: { items: TranscriptItem[]; children: ReactNode }) {
  const [active, setActive] = useState(none);
  const hold = useCallback((id: string) => {
    setActive(previous => new Set(previous).add(id));
    return () => setActive(previous => {
      const next = new Set(previous);
      next.delete(id);
      return next;
    });
  }, []);
  const waiting = useMemo(() => {
    if (!active.size) return none;
    const replies = new Set<string>();
    let blocked = false;
    for (const item of items) {
      if (item.role === "user" || item.type === "divider") blocked = false;
      else if (active.has(item.id) || item.summaryItems?.some(child => active.has(child.id))) blocked = true;
      else if (blocked && item.type === "text" && !item.rawOutput) replies.add(item.id);
    }
    return replies.size ? replies : none;
  }, [active, items]);
  return <HoldThinking.Provider value={hold}>
    <WaitingReplies.Provider value={waiting}>{children}</WaitingReplies.Provider>
  </HoldThinking.Provider>;
}

export function AssistantReplyRow({ item, streaming, revealInitial }: {
  item: TranscriptItem; streaming: boolean; revealInitial: boolean;
}) {
  const waiting = useContext(WaitingReplies).has(item.id);
  // A late reasoning backfill must never take away text somebody is reading.
  // Keep the first-reveal intent even if message_end arrives during the wait.
  const [deferred] = useState(waiting);
  const shown = useRef(false);
  useLayoutEffect(() => { if (!waiting) shown.current = true; }, [waiting]);
  if (waiting && !shown.current) return null;
  return <div className="chat-message-row assistant">
    <div className="chat-bubble-assistant chat-message-assistant">
      <StreamingAssistantBubble content={item.content || ""} isStreaming={streaming}
        revealInitial={deferred || revealInitial} timing={item.piNTiming} />
      {item.reply ? <ReplyActions reply={item.reply} /> : item.finalResponseCopy && item.content?.trim() && (
        <ReplyActions reply={{ text: item.content.trim() }} />
      )}
    </div>
  </div>;
}

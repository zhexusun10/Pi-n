import React, { useRef, useEffect, useLayoutEffect, useCallback } from "react";
import { TRANSCRIPT_SCROLL_ADJUSTED_EVENT } from "../../../services/transcriptScroll";

interface PaneLayout {
  currentRunKey: string;
  showRightPane: boolean;
  isResizing: boolean;
  reduceMotion: boolean | null;
  splitRatio: number;
  workbenchRef: React.RefObject<HTMLDivElement | null>;
  chatScrollRef: React.RefObject<HTMLDivElement | null>;
  isFollowingLayout: () => boolean;
  recordPosition: (scroll: HTMLElement) => void;
}

export function useConversationPaneReflow({ currentRunKey, showRightPane, isResizing, reduceMotion,
  splitRatio, workbenchRef, chatScrollRef, isFollowingLayout, recordPosition }: PaneLayout) {
  // Reflow the shared transcript once per toggle. On close, keep the split
  // layout until the wider viewport can show the entire right-aligned bubble.
  const conversationPaneRef = useRef<HTMLDivElement>(null);
  const prevPaneTransitionRef = useRef<{ runKey: string; showRightPane: boolean }>({
    runKey: currentRunKey,
    showRightPane,
  });
  const contentWidthLockCleanupRef = useRef<(() => void) | null>(null);
  const releaseContentWidthLock = useCallback(() => {
    contentWidthLockCleanupRef.current?.();
    contentWidthLockCleanupRef.current = null;
    const pane = conversationPaneRef.current;
    if (pane) {
      delete pane.dataset.contentWidthLocking;
      pane.style.removeProperty("--conversation-content-max-width");
      pane.style.removeProperty("--conversation-content-start-margin-left");
    }
  }, []);
  useEffect(() => {
    if (isResizing) releaseContentWidthLock();
  }, [isResizing, releaseContentWidthLock]);
  useEffect(() => () => {
    contentWidthLockCleanupRef.current?.();
    contentWidthLockCleanupRef.current = null;
  }, []);
  useLayoutEffect(() => {
    const prev = prevPaneTransitionRef.current;
    prevPaneTransitionRef.current = { runKey: currentRunKey, showRightPane };
    if (prev.runKey !== currentRunKey || prev.showRightPane === showRightPane || reduceMotion || isResizing) {
      releaseContentWidthLock();
      return;
    }
    const wb = workbenchRef.current;
    const pane = conversationPaneRef.current;
    const scroll = chatScrollRef.current;
    if (!wb || !pane || !scroll) return;
    const wbWidth = wb.clientWidth;
    if (wbWidth <= 720) return;

    const targetPaneWidth = showRightPane
      ? Math.max(280, Math.min(wbWidth * splitRatio, wbWidth * 0.85, wbWidth - 320))
      : wbWidth;
    const paneRect = pane.getBoundingClientRect();
    const scrollStyle = getComputedStyle(scroll);
    const padX = (parseFloat(scrollStyle.paddingLeft) || 0) + (parseFloat(scrollStyle.paddingRight) || 0);
    const currentInnerWidth = scroll.clientWidth - padX;
    const totalInset = Math.max(0, paneRect.width - currentInnerWidth);
    const stream = scroll.querySelector<HTMLElement>(".chat-messages-stream");
    if (!stream) return;
    const targetContentWidth = Math.min(860, Math.max(200, Math.round((targetPaneWidth - totalInset) * 100) / 100));
    const currentContentWidth = stream.getBoundingClientRect().width;
    if (!contentWidthLockCleanupRef.current && Math.abs(targetContentWidth - currentContentWidth) <= 1) return;
    const startMarginLeft = parseFloat(getComputedStyle(stream).marginLeft) || 0;

    const preserveScrollPosition = (updateLayout: () => void) => {
      const distanceFromBottom = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight;
      const pinBottom = distanceFromBottom <= 4 || isFollowingLayout();
      let anchorRow: HTMLElement | null = null;
      let anchorTop = 0;
      if (!pinBottom) {
        const scrollRect = scroll.getBoundingClientRect();
        const scrollTopEdge = scrollRect.top + scroll.clientTop;
        const scrollBottomEdge = scrollTopEdge + scroll.clientHeight;
        const rows = scroll.querySelectorAll<HTMLElement>("[data-transcript-id], .chat-message-row");
        for (const row of rows) {
          const rect = row.getBoundingClientRect();
          if (rect.top >= scrollTopEdge - 4 && rect.top < scrollBottomEdge) {
            anchorRow = row;
            anchorTop = rect.top;
            break;
          }
          if (!anchorRow && rect.bottom > scrollTopEdge + 4) {
            anchorRow = row;
            anchorTop = rect.top;
          }
        }
      }

      updateLayout();
      if (pinBottom) {
        scroll.scrollTop = scroll.scrollHeight;
      } else if (anchorRow?.isConnected) {
        const delta = anchorRow.getBoundingClientRect().top - anchorTop;
        if (Math.abs(delta) >= 0.5) scroll.scrollTop += delta;
      }
      recordPosition(scroll);
      scroll.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
    };

    // A quick reversal takes ownership of the previous transition's cleanup.
    contentWidthLockCleanupRef.current?.();
    preserveScrollPosition(() => {
      const lockedWidth = showRightPane ? targetContentWidth : currentContentWidth;
      pane.style.setProperty("--conversation-content-max-width", `${lockedWidth}px`);
      pane.style.setProperty("--conversation-content-start-margin-left", `${startMarginLeft}px`);
      pane.dataset.contentWidthLocking = showRightPane ? "opening" : "closing";
    });

    const settle = () => {
      if (showRightPane || chatScrollRef.current !== scroll) releaseContentWidthLock();
      else preserveScrollPosition(releaseContentWidthLock);
    };
    const onTransitionEnd = (event: TransitionEvent) => {
      if (event.target === pane && (event.propertyName === "width" || event.propertyName === "max-width")) {
        settle();
      }
    };
    const onWindowResize = () => releaseContentWidthLock();
    const timer = setTimeout(settle, 520);
    pane.addEventListener("transitionend", onTransitionEnd);
    window.addEventListener("resize", onWindowResize);
    contentWidthLockCleanupRef.current = () => {
      clearTimeout(timer);
      pane.removeEventListener("transitionend", onTransitionEnd);
      window.removeEventListener("resize", onWindowResize);
    };
  }, [currentRunKey, showRightPane, reduceMotion, isResizing, splitRatio, releaseContentWidthLock, isFollowingLayout, recordPosition]);

  return conversationPaneRef;
}

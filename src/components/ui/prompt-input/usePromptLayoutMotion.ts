import { useCallback, useLayoutEffect, type MutableRefObject } from "react";
import { COMPOSER_HEIGHT_SYNC_EVENT } from "../../../services/transcriptScroll";
import {
  activeComposers,
  departingComposerSnapshots,
  HANDOFF_SNAPSHOT_TTL_MS,
  measureComposerSnapshot,
  measureSendButtonSnapshot,
  PROMPT_BOX_RESIZE_DURATION,
  type ComposerHandoffSnapshot,
} from "./shared";

interface UsePromptLayoutMotionParams {
  compact: boolean;
  isExpanded: boolean;
  isAwaitingAcceptance: boolean;
  currentText: string;
  reduceMotion: boolean | null;
  expandDelay: number;
  layoutId?: string;
  hasModeSelector: boolean;
  hasModeSelectorRef: MutableRefObject<boolean>;
  reduceMotionRef: MutableRefObject<boolean | null>;
  containerRef: MutableRefObject<HTMLDivElement | null>;
  flowRef: MutableRefObject<HTMLDivElement | null>;
  textareaRowRef: MutableRefObject<HTMLDivElement | null>;
  modeSelectorRef: MutableRefObject<HTMLDivElement | null>;
  sendButtonRef: MutableRefObject<HTMLButtonElement | null>;
  internalTextareaRef: MutableRefObject<HTMLTextAreaElement | null>;
  resizeFromRef: MutableRefObject<number | null>;
  resizeAnimationRef: MutableRefObject<Animation | null>;
  handoffAnimationRef: MutableRefObject<Animation | null>;
  modeSelectorAnimationRef: MutableRefObject<Animation | null>;
  sendButtonAnimationRef: MutableRefObject<Animation | null>;
  hasMeasuredHeightRef: MutableRefObject<boolean>;
  resizeTextareaRef: MutableRefObject<() => void>;
  followInputEndRef: MutableRefObject<boolean>;
  revealInputEnd: () => void;
  setCanExpand: (canExpand: boolean) => void;
}

export function usePromptLayoutMotion({
  compact,
  isExpanded,
  isAwaitingAcceptance,
  currentText,
  reduceMotion,
  expandDelay,
  layoutId,
  hasModeSelector,
  hasModeSelectorRef,
  reduceMotionRef,
  containerRef,
  flowRef,
  textareaRowRef,
  modeSelectorRef,
  sendButtonRef,
  internalTextareaRef,
  resizeFromRef,
  resizeAnimationRef,
  handoffAnimationRef,
  modeSelectorAnimationRef,
  sendButtonAnimationRef,
  hasMeasuredHeightRef,
  resizeTextareaRef,
  followInputEndRef,
  revealInputEnd,
  setCanExpand,
}: UsePromptLayoutMotionParams) {
  // Measure natural textarea heights, then animate the box. Preserve a reader's
  // scroll position, but keep a newly inserted end-of-draft caret visible at
  // the animated height, not just at the measured final height.
  const resizeTextarea = useCallback(() => {
    const textarea = internalTextareaRef.current;
    const box = containerRef.current;
    if (!textarea || !box) return;
    const explicitToggle = resizeFromRef.current !== null;
    if (isExpanded && !explicitToggle) {
      // Editing must not cancel an in-flight expansion (or its copy-exit delay).
      textarea.style.height = "100%";
      textarea.style.overflowY = "auto";
      revealInputEnd();
      if (!resizeAnimationRef.current) followInputEndRef.current = false;
      return;
    }
    const from = resizeFromRef.current ?? box.getBoundingClientRect().height;
    resizeFromRef.current = null;
    handoffAnimationRef.current?.cancel();
    handoffAnimationRef.current = null;
    resizeAnimationRef.current?.cancel();
    resizeAnimationRef.current = null;
    box.removeAttribute("data-resizing");
    const scrollTop = textarea.scrollTop;
    if (isExpanded) {
      textarea.style.height = "100%";
      textarea.style.overflowY = "auto";
    } else {
      textarea.style.overflowY = "hidden";
      textarea.style.height = "auto";
      const maxHeight = compact ? 140 : 200;
      const minHeight = compact ? 36 : 46;
      const contentHeight = currentText.trim() ? textarea.scrollHeight : minHeight;
      setCanExpand(contentHeight >= maxHeight);
      textarea.style.height = `${Math.max(minHeight, Math.min(contentHeight, maxHeight))}px`;
      textarea.style.overflowY = contentHeight > maxHeight ? "auto" : "hidden";
    }
    textarea.scrollTop = scrollTop;

    const target = box.getBoundingClientRect();
    const measuredBefore = hasMeasuredHeightRef.current;
    hasMeasuredHeightRef.current = true;
    // Collapse synchronously on submit instead of running a 240ms shrink WAAPI
    // animation whose ResizeObserver ticks fight the follow-up message and
    // Working… reveal. Sync the reserved flow height and notify the scroller
    // before paint so bottom padding settles in the same commit.
    if (!measuredBefore || reduceMotion || isAwaitingAcceptance || Math.abs(from - target.height) < 1) {
      if (isAwaitingAcceptance) {
        let flowChanged = false;
        if (layoutId && flowRef.current && !handoffAnimationRef.current) {
          const settledHeight = `${Math.round(target.height)}px`;
          if (flowRef.current.style.height !== settledHeight) {
            flowRef.current.style.height = settledHeight;
            flowChanged = true;
          }
        }
        if (flowChanged || Math.abs(from - target.height) >= 1) {
          box.dispatchEvent(new Event(COMPOSER_HEIGHT_SYNC_EVENT, { bubbles: true }));
        }
      }
      revealInputEnd();
      followInputEndRef.current = false;
      return;
    }
    box.setAttribute("data-resizing", "");
    const animation = box.animate([
      { height: `${from}px` },
      { height: isExpanded ? "80dvh" : `${target.height}px` },
    ], {
      duration: PROMPT_BOX_RESIZE_DURATION * 1000,
      delay: explicitToggle && isExpanded ? expandDelay * 1000 : 0,
      easing: "cubic-bezier(0.22, 1, 0.36, 1)",
      fill: "backwards",
    });
    resizeAnimationRef.current = animation;
    // The backwards fill temporarily shrinks the textarea again. Restore the
    // end against this actual viewport before the first animated paint.
    revealInputEnd();
    animation.onfinish = () => {
      if (resizeAnimationRef.current !== animation) return;
      resizeAnimationRef.current = null;
      box.removeAttribute("data-resizing");
      revealInputEnd();
      followInputEndRef.current = false;
    };
  }, [compact, isExpanded, isAwaitingAcceptance, currentText, layoutId, reduceMotion, expandDelay, revealInputEnd, setCanExpand]);

  resizeTextareaRef.current = resizeTextarea;

  useLayoutEffect(() => {
    resizeTextarea();
  }, [currentText, resizeTextarea]);

  // Keep the active composer registry aligned if the mode selector toggles
  // without changing `layoutId`.
  useLayoutEffect(() => {
    const box = containerRef.current;
    if (!layoutId || !box) return;
    const current = activeComposers.get(layoutId);
    if (current?.element === box) current.hasModeSelector = hasModeSelector;
  }, [layoutId, hasModeSelector]);

  // Smoothly morph width, height, surface tint, and landing mode selector
  // across shared-composer navigation handoffs instead of snapping them on
  // frame 0 while the bottom anchor glides.
  useLayoutEffect(() => {
    const box = containerRef.current;
    if (!layoutId || !box) return;

    // Reserve the settled flow height before measuring targetRect so the
    // landing flex layout already reflects the real composer height.
    const initialHeight = Math.round(box.getBoundingClientRect().height);
    if (flowRef.current && initialHeight > 0) {
      const reserved = `${initialHeight}px`;
      if (flowRef.current.style.height !== reserved) flowRef.current.style.height = reserved;
    }

    let prev: ComposerHandoffSnapshot | null = null;
    const existing = activeComposers.get(layoutId);
    if (existing && existing.element !== box && existing.element.isConnected) {
      prev = measureComposerSnapshot(existing.element, existing.hasModeSelector);
    } else {
      const departed = departingComposerSnapshots.get(layoutId);
      if (departed && performance.now() - departed.capturedAt <= HANDOFF_SNAPSHOT_TTL_MS) {
        prev = departed;
      }
    }
    departingComposerSnapshots.delete(layoutId);
    activeComposers.set(layoutId, { element: box, hasModeSelector: hasModeSelectorRef.current });

    if (prev && !reduceMotionRef.current && typeof box.animate === "function") {
      const targetRect = box.getBoundingClientRect();
      const targetBg = getComputedStyle(box).backgroundColor;
      const targetTextareaWidth = internalTextareaRef.current?.getBoundingClientRect().width ?? 0;
      const fromFrame: Keyframe = {};
      const toFrame: Keyframe = {};
      let animateBox = false;
      let animateHeight = false;

      const dx = prev.left - targetRect.left;
      const dy = prev.bottom - targetRect.bottom;
      if (Math.abs(dx) >= 0.5 || Math.abs(dy) >= 0.5) {
        fromFrame.transform = `translate3d(${dx}px, ${dy}px, 0)`;
        toFrame.transform = "translate3d(0px, 0px, 0)";
        animateBox = true;
      }

      if (Math.abs(prev.width - targetRect.width) >= 1) {
        fromFrame.width = `${prev.width}px`;
        toFrame.width = `${targetRect.width}px`;
        if (prev.width > targetRect.width) {
          fromFrame.maxWidth = `${prev.width}px`;
          toFrame.maxWidth = `${targetRect.width}px`;
        }
        animateBox = true;
      }

      const textareaRow = textareaRowRef.current;
      const chromeHeight = textareaRow
        ? targetRect.height - textareaRow.getBoundingClientRect().height
        : 0;
      const safeFromHeight = Math.max(prev.height, chromeHeight + 24);
      if (Math.abs(safeFromHeight - targetRect.height) >= 1) {
        fromFrame.height = `${safeFromHeight}px`;
        toFrame.height = `${targetRect.height}px`;
        animateBox = true;
        animateHeight = true;
      }

      if (prev.backgroundColor && targetBg && prev.backgroundColor !== targetBg) {
        fromFrame.backgroundColor = prev.backgroundColor;
        toFrame.backgroundColor = targetBg;
        animateBox = true;
      }

      if (animateBox) {
        // Lock the flow placeholder to the settled target height so animated
        // box heights do not shift centered landing layouts during handoff.
        if (flowRef.current) flowRef.current.style.height = `${Math.round(targetRect.height)}px`;
        if (animateHeight) box.setAttribute("data-resizing", "");
        const animation = box.animate([fromFrame, toFrame], {
          duration: PROMPT_BOX_RESIZE_DURATION * 1000,
          easing: "cubic-bezier(0.22, 1, 0.36, 1)",
          fill: "backwards",
        });
        handoffAnimationRef.current = animation;
        const cleanup = (finished: boolean) => {
          if (handoffAnimationRef.current !== animation) return;
          handoffAnimationRef.current = null;
          if (animateHeight && !resizeAnimationRef.current) {
            box.removeAttribute("data-resizing");
          }
          if (flowRef.current && box.isConnected) {
            const settledHeight = `${Math.round(box.getBoundingClientRect().height)}px`;
            if (flowRef.current.style.height !== settledHeight) {
              flowRef.current.style.height = settledHeight;
            }
          }
          if (finished && internalTextareaRef.current && box.isConnected) {
            const finalWidth = internalTextareaRef.current.getBoundingClientRect().width;
            if (Math.abs(finalWidth - targetTextareaWidth) >= 1) {
              resizeTextareaRef.current();
            }
          }
        };
        animation.onfinish = () => cleanup(true);
        animation.oncancel = () => cleanup(false);
      }

      const modeSelector = modeSelectorRef.current;
      if (
        !prev.hasModeSelector &&
        hasModeSelectorRef.current &&
        modeSelector &&
        typeof modeSelector.animate === "function"
      ) {
        const modeAnim = modeSelector.animate(
          [
            { opacity: 0, transform: "translateX(8px) scale(0.96)" },
            { opacity: 1, transform: "translateX(0px) scale(1)" },
          ],
          {
            duration: 240,
            delay: animateBox ? 40 : 0,
            easing: "cubic-bezier(0.22, 1, 0.36, 1)",
            fill: "backwards",
          }
        );
        modeSelectorAnimationRef.current = modeAnim;
        const cleanupMode = () => {
          if (modeSelectorAnimationRef.current === modeAnim) {
            modeSelectorAnimationRef.current = null;
          }
        };
        modeAnim.onfinish = cleanupMode;
        modeAnim.oncancel = cleanupMode;
      }

      const sendButton = sendButtonRef.current;
      const targetSendButton = measureSendButtonSnapshot(sendButton);
      if (
        prev.sendButton &&
        targetSendButton &&
        sendButton &&
        typeof sendButton.animate === "function" &&
        (
          prev.sendButton.backgroundColor !== targetSendButton.backgroundColor ||
          prev.sendButton.color !== targetSendButton.color ||
          prev.sendButton.opacity !== targetSendButton.opacity ||
          prev.sendButton.boxShadow !== targetSendButton.boxShadow
        )
      ) {
        const sendAnim = sendButton.animate(
          [
            {
              backgroundColor: prev.sendButton.backgroundColor,
              color: prev.sendButton.color,
              opacity: prev.sendButton.opacity,
              boxShadow: prev.sendButton.boxShadow,
            },
            {
              backgroundColor: targetSendButton.backgroundColor,
              color: targetSendButton.color,
              opacity: targetSendButton.opacity,
              boxShadow: targetSendButton.boxShadow,
            },
          ],
          {
            duration: 180,
            easing: "cubic-bezier(0.16, 1, 0.3, 1)",
            fill: "backwards",
          }
        );
        sendButtonAnimationRef.current = sendAnim;
        const cleanupSend = () => {
          if (sendButtonAnimationRef.current === sendAnim) {
            sendButtonAnimationRef.current = null;
          }
        };
        sendAnim.onfinish = cleanupSend;
        sendAnim.oncancel = cleanupSend;
      }
    }

    return () => {
      const current = activeComposers.get(layoutId);
      if (current?.element === box) {
        const snapshot = measureComposerSnapshot(box, current.hasModeSelector);
        if (snapshot) departingComposerSnapshots.set(layoutId, snapshot);
        activeComposers.delete(layoutId);
      }
      handoffAnimationRef.current?.cancel();
      handoffAnimationRef.current = null;
      if (!resizeAnimationRef.current) box.removeAttribute("data-resizing");
      modeSelectorAnimationRef.current?.cancel();
      modeSelectorAnimationRef.current = null;
      sendButtonAnimationRef.current?.cancel();
      sendButtonAnimationRef.current = null;
    };
  }, [layoutId]);

  // The shared projection measures a zero-height bottom anchor, not the box's
  // changing top edge. Reserve the real height in flow so transcript padding
  // and landing layout still see the complete composer, including attachments
  // and every frame of an expanded-editor resize.
  useLayoutEffect(() => {
    const box = containerRef.current;
    const flow = flowRef.current;
    if (!layoutId || !box || !flow) return;
    const reserveHeight = () => {
      if (handoffAnimationRef.current) return;
      const height = `${Math.round(box.getBoundingClientRect().height)}px`;
      if (flow.style.height !== height) flow.style.height = height;
    };
    reserveHeight();
    const observer = new ResizeObserver(reserveHeight);
    observer.observe(box);
    return () => observer.disconnect();
  }, [layoutId]);

  // Wrapping can change when the window or workbench split is resized, too.
  useLayoutEffect(() => {
    const textarea = internalTextareaRef.current;
    if (!textarea) return;
    let width = textarea.getBoundingClientRect().width;
    const observer = new ResizeObserver(() => {
      const nextWidth = textarea.getBoundingClientRect().width;
      if (handoffAnimationRef.current) {
        width = nextWidth;
        return;
      }
      if (nextWidth !== width) {
        width = nextWidth;
        resizeTextarea();
      }
      revealInputEnd();
    });
    observer.observe(textarea);
    return () => observer.disconnect();
  }, [resizeTextarea, revealInputEnd]);

  useLayoutEffect(() => {
    const box = containerRef.current;
    return () => {
      resizeAnimationRef.current?.cancel();
      resizeAnimationRef.current = null;
      box?.removeAttribute("data-resizing");
    };
  }, []);

  return { resizeTextarea };
}

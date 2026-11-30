import React, { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useReducedMotion } from "motion/react";
import { TRANSCRIPT_SCROLL_ADJUSTED_EVENT } from "../services/transcriptScroll";
import {
  AlertCircle,
  ChevronDown,
  ChevronRight,
  FileCode,
  FileEdit,
  FileText,
  Folder,
  Globe,
  Layers,
  Network,
  Search,
  Sparkles,
  SquareTerminal,
  Wrench,
} from "lucide-react";
import type { TranscriptItem } from "../types";
import { summarizeActivityGroup, type ActivitySummaryIcon } from "../services/activitySummary";
import { CollapsibleCardBody } from "./CollapsibleCardBody";
import { ToolCallCard } from "./ToolCallCard";
import { ThinkingCard } from "./ThinkingCard";
import { CompactedCard } from "./CompactedCard";
import { TranscriptErrorCard } from "./TranscriptErrorCard";
import { TranscriptNoticeCard } from "./TranscriptNoticeCard";

export type CardsTransitionPhase = "idle" | "collapsing" | "expanding";

interface ActivitySummaryRowProps {
  item: TranscriptItem;
  expanded?: boolean;
  transitionPhase?: CardsTransitionPhase;
  defaultThinkingExpanded?: boolean;
  showNotices?: boolean;
  getChildExpanded?: (id: string) => boolean | undefined;
  onExpandedChange?: (expanded: boolean, card?: HTMLElement) => void;
  onChildResize?: (expanded: boolean, card?: HTMLElement) => void;
  onChildExpandedChange?: (child: TranscriptItem, expanded: boolean, card?: HTMLElement) => void;
}

export const CARDS_TRANSITION_DURATION_MS = 260;
export const CARDS_TRANSITION_MAX_DURATION_MS = 320;
const VIEWPORT_BUDGET_MARGIN_PX = 28;
// A conservative lower bound for a full header plus the list gap. Keep enough
// cards to cover the entire clipped track even when all their bodies are folded.
const MIN_TRANSITION_CARD_STRIDE_PX = 24;

function resolveCardsTransitionDuration(totalAnimatedPx: number): number {
  if (totalAnimatedPx <= 260) return CARDS_TRANSITION_DURATION_MS;
  const ratio = Math.min(1, (totalAnimatedPx - 260) / 500);
  return Math.round(
    CARDS_TRANSITION_DURATION_MS +
    (CARDS_TRANSITION_MAX_DURATION_MS - CARDS_TRANSITION_DURATION_MS) * ratio,
  );
}

// Blend from crisp ease-out cubic (for compact reveals) toward a softer
// curve (for viewport-scale multi-card reveals) so expanding many cards never
// kicks a full screen of cards at 3x average velocity on frame 1.
function easeCardsTransition(t: number, softness = 0): number {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  const inv = 1 - t;
  const cubicOut = 1 - inv * inv * inv;
  if (softness <= 0) return cubicOut;
  const quadOut = 1 - inv * inv;
  const sineInOut = 0.5 * (1 - Math.cos(Math.PI * t));
  const gentle = 0.45 * sineInOut + 0.55 * quadOut;
  return cubicOut + (gentle - cubicOut) * Math.min(1, softness);
}

type PendingTransitionRow = {
  headerTrack?: HTMLDivElement;
  headerInner?: HTMLDivElement;
  bodyTrack: HTMLDivElement;
  bodyInner: HTMLDivElement;
  collapsing: boolean;
  keepBodyOpen: boolean;
  active: ActiveTransitionRow | null;
};

type ActiveTransitionRow = {
  headerTrack?: HTMLDivElement;
  headerInner?: HTMLDivElement;
  bodyTrack: HTMLDivElement;
  bodyInner: HTMLDivElement;
  headerHeight: number;
  bodyHeight: number;
  maxBodyHeight: number;
  bottomAlign: boolean;
  skipHeaderCollapse: boolean;
  snapCollapsed: boolean;
  collapsing: boolean;
  keepBodyOpen: boolean;
  lastHeaderHeight: number;
  lastBodyHeight: number;
  startHeaderHeight: number;
  startBodyHeight: number;
};

const pendingTransitionRows = new Set<PendingTransitionRow>();
const activeTransitionRows = new Set<ActiveTransitionRow>();
const previousTransitionRows = new WeakMap<HTMLDivElement, ActiveTransitionRow>();
let pendingFlushScheduled = false;
let transitionRafId: number | null = null;
let transitionCompleteRafId: number | null = null;
let transitionStartedAt = 0;
let transitionDurationMs = CARDS_TRANSITION_DURATION_MS;
let transitionSoftness = 0;
let transitionTailCardLimit: number | null = null;
let awaitingFirstPaint = false;
let lastAppliedEased = 0;
let transitionGeneration = 0;
let transitionOnComplete: (() => void) | null = null;

type CardsTransitionAnchor = {
  scroller: HTMLElement;
  trigger: HTMLElement | null;
  pinToBottom: boolean;
  targetTop: number;
  carriedRoom: number;
  tailRoom: number;
  startScroll: number;
  startBias: number;
  cleanup: () => void;
};
const TAIL_ROOM = "--cards-transition-tail-room";
let activeTransitionAnchor: CardsTransitionAnchor | null = null;

// Round edges in one coordinate space, not individual track heights. The
// rounded position of a reply must not be the sum of several rounding errors.
function roundTrackEdges(start = 0, direction = 1, fromStart = false) {
  const step = scrollPixelStep();
  const snap = fromStart ? Math.trunc : Math.round;
  let edge = start / step;
  return (height: number, initial: number) => {
    const previous = edge;
    edge += direction * (fromStart ? height - initial : height) / step;
    return (fromStart ? initial : 0) + direction * (snap(edge) - snap(previous)) * step;
  };
}

function applyRowAt(row: ActiveTransitionRow, eased: number, roundHeight = roundTrackEdges(), fromBottom = false) {
  // Match the intrinsic layout on the handoff frame and preserve the exact
  // displayed height on reversal. CSS heights can be fractional at desktop DPI.
  const trackHeight = eased === 0 || eased === 1 ? (height: number) => height : roundHeight;
  if (row.skipHeaderCollapse || row.snapCollapsed) {
    if (row.headerTrack) {
      if (row.headerHeight !== row.lastHeaderHeight) {
        row.headerTrack.style.height = `${row.headerHeight}px`;
        row.lastHeaderHeight = row.headerHeight;
      }
    }
    if (!row.keepBodyOpen) {
      row.bodyTrack.style.height = "0px";
      row.bodyTrack.style.visibility = "hidden";
      row.lastBodyHeight = 0;
    }
    return;
  }

  const headerTarget = row.collapsing ? row.headerHeight : 0;
  const bodyTarget = row.collapsing ? 0 : row.bodyHeight;
  const headerHeight = row.startHeaderHeight + (headerTarget - row.startHeaderHeight) * eased;
  const bodyHeight = row.startBodyHeight + (bodyTarget - row.startBodyHeight) * eased;
  const applyHeader = () => {
    if (!row.headerTrack) return;
    const height = trackHeight(headerHeight, row.startHeaderHeight);
    if (height !== row.lastHeaderHeight) {
      row.headerTrack.style.height = `${height}px`;
      row.lastHeaderHeight = height;
    }
  };
  const applyBody = () => {
    if (row.keepBodyOpen) return;
    const height = trackHeight(bodyHeight, row.startBodyHeight);
    if (height !== row.lastBodyHeight) {
      row.bodyTrack.style.height = `${height}px`;
      row.lastBodyHeight = height;
    }
    row.bodyTrack.style.visibility = height > 0 ? "" : "hidden";
  };
  if (fromBottom) {
    applyBody();
    applyHeader();
  } else {
    applyHeader();
    applyBody();
  }
}

// scrollHeight is reported in whole CSS pixels, while a desktop WebView
// scrolls in device pixels. Use edges representable on both grids (e.g.
// 2 CSS pixels at 150%, 4 at 125%) so scroll and track deltas agree.
function scrollPixelStep() {
  const scale = window.devicePixelRatio || 1;
  for (let css = 1; css <= 16; css++) {
    if (Math.abs(css * scale - Math.round(css * scale)) < 0.00001) return css;
  }
  return 1 / scale;
}

function clippedBodyHeight(fullHeight: number, limit: number) {
  if (fullHeight <= limit) return fullHeight;
  const step = scrollPixelStep();
  return Math.max(0, fullHeight - Math.ceil((fullHeight - limit) / step) * step);
}

function projectScrollRange(overflow: number) {
  let from = overflow, to = overflow;
  for (const row of activeTransitionRows) {
    if (row.skipHeaderCollapse || row.snapCollapsed) continue;
    if (row.headerTrack) {
      from += row.startHeaderHeight - row.lastHeaderHeight;
      to += (row.collapsing ? row.headerHeight : 0) - row.lastHeaderHeight;
    }
    if (!row.keepBodyOpen) {
      from += row.startBodyHeight - row.lastBodyHeight;
      to += (row.collapsing ? 0 : row.bodyHeight) - row.lastBodyHeight;
    }
  }
  return { from, to };
}

// scrollHeight bottoms out at clientHeight. When only one endpoint fits, a
// hard bottom pin starts/stops scrolling partway through the reveal, making
// replies reverse direction. Reserve enough range to interpolate scrollTop
// on the tracks' own clock without changing either settled layout.
function prepareTransitionTailRoom() {
  const anchor = activeTransitionAnchor;
  if (!anchor?.pinToBottom) return;
  const { scroller } = anchor;
  const viewport = scroller.clientHeight;
  const measured = scroller.scrollHeight - viewport;
  let overflow = measured - anchor.carriedRoom;
  if (!measured) {
    // Measure the unclamped content extent without resizing the scroller itself.
    scroller.style.setProperty(TAIL_ROOM, `${viewport}px`);
    overflow = scroller.scrollHeight - 2 * viewport;
  }
  const { from, to } = projectScrollRange(overflow);
  if (anchor.carriedRoom || Math.max(from, to) > 0) {
    anchor.tailRoom = Math.max(anchor.carriedRoom, -from, -to);
  }
  if (anchor.tailRoom) {
    anchor.tailRoom = Math.ceil(anchor.tailRoom / scrollPixelStep()) * scrollPixelStep();
    scroller.style.setProperty(TAIL_ROOM, `${anchor.tailRoom}px`);
    if (anchor.trigger) scroller.scrollTop += anchor.trigger.getBoundingClientRect().top - anchor.targetTop;
    anchor.startScroll = scroller.scrollTop;
    const range = projectScrollRange(scroller.scrollHeight - viewport - anchor.tailRoom);
    anchor.startBias = anchor.startScroll - Math.max(0, range.from + anchor.carriedRoom);
  } else scroller.style.removeProperty(TAIL_ROOM);
}

function interpolatedScrollTop(anchor: CardsTransitionAnchor, overflow: number, eased: number) {
  const { from, to } = projectScrollRange(overflow - anchor.tailRoom);
  const start = Math.max(0, from + anchor.carriedRoom) + anchor.startBias;
  return start + (Math.max(0, to) - start) * eased;
}

function syncTransitionAnchorScroll(emitEvent = true) {
  const anchor = activeTransitionAnchor;
  if (!anchor || !anchor.scroller.isConnected) return;
  const { scroller, trigger, pinToBottom, targetTop } = anchor;
  if (pinToBottom) {
    if (!anchor.tailRoom || lastAppliedEased === 1) {
      // scrollHeight and clientHeight are integer CSS pixels. Let the browser
      // clamp to its real (possibly fractional) limit on the final paint,
      // before switching to the ordinary virtualized rows.
      if (anchor.tailRoom) {
        anchor.tailRoom = 0;
        scroller.style.removeProperty(TAIL_ROOM);
      }
      const previousTop = scroller.scrollTop;
      scroller.scrollTop = scroller.scrollHeight;
      if (emitEvent && scroller.scrollTop !== previousTop) scroller.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
      return;
    }
    // Use live geometry: streaming can add rows while the toggle is in flight.
    const overflow = scroller.scrollHeight - scroller.clientHeight;
    const step = scrollPixelStep();
    const delta = interpolatedScrollTop(anchor, overflow, lastAppliedEased) - anchor.startScroll;
    const target = anchor.startScroll + Math.trunc(delta / step) * step;
    if (Math.abs(scroller.scrollTop - target) >= 0.5) {
      scroller.scrollTop = target;
      if (emitEvent) scroller.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
    }
    return;
  }
  if (trigger && trigger.isConnected) {
    const delta = trigger.getBoundingClientRect().top - targetTop;
    if (Math.abs(delta) >= 0.5) {
      scroller.scrollTop += delta;
      if (emitEvent) scroller.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
    }
  }
}

function flushPendingTransitionRows(syncAnchor = true) {
  if (pendingTransitionRows.size === 0) return;
  const batch = [...pendingTransitionRows];
  pendingTransitionRows.clear();

  const anchor = activeTransitionAnchor;
  const scroller = anchor?.scroller?.isConnected ? anchor.scroller : null;
  const scrollerRect = scroller ? scroller.getBoundingClientRect() : null;
  const viewTop = scroller && scrollerRect ? scrollerRect.top + scroller.clientTop : 0;
  const viewHeight = scroller ? (scroller.clientHeight || 600) : 0;
  const viewBottom = viewTop + viewHeight;
  const scrollContentBottom = scroller ? viewTop - scroller.scrollTop + scroller.scrollHeight : 0;
  const anchorY = anchor && scroller
    ? (anchor.pinToBottom
      ? viewBottom
      : (anchor.trigger?.isConnected
        ? Math.min(viewBottom, Math.max(viewTop, anchor.trigger.getBoundingClientRect().top))
        : viewBottom))
    : 0;

  // Pass 1 (READ ONLY): measure all intrinsic track heights and positions in a
  // single layout pass instead of alternating read/write/scrollTop per row.
  type MeasuredRow = {
    entry: PendingTransitionRow;
    headerHeight: number;
    fullBodyHeight: number;
    rowTop: number;
    rowBottom: number;
    maxBodyHeight: number;
    bottomAlign: boolean;
    skipHeaderCollapse: boolean;
    snapCollapsed: boolean;
  };
  const measured: MeasuredRow[] = [];
  for (const entry of batch) {
    const headerHeight = entry.headerInner?.getBoundingClientRect().height ?? 0;
    const fullBodyHeight = entry.bodyInner.getBoundingClientRect().height;
    const bodyRect = entry.bodyTrack.getBoundingClientRect();
    measured.push({
      entry,
      headerHeight,
      fullBodyHeight,
      rowTop: entry.headerTrack?.getBoundingClientRect().top ?? bodyRect.top,
      rowBottom: bodyRect.bottom,
      maxBodyHeight: Infinity,
      bottomAlign: false,
      skipHeaderCollapse: false,
      snapCollapsed: false,
    });
  }
  measured.sort((a, b) => a.rowTop - b.rowTop);

  // Allocate a viewport-bounded animation height budget outward from the scroll
  // anchor so expanding/collapsing dozens of cards animates only the portion
  // that can actually enter or leave the viewport, bottom-aligned above a
  // bottom anchor so final visible cards unfurl in place with zero handoff snap.
  if (scroller && anchor && viewHeight > 0) {
    const aboveAnchor: MeasuredRow[] = [];
    const belowAnchor: MeasuredRow[] = [];
    for (const item of measured) {
      if (anchor.pinToBottom || item.rowBottom <= anchorY + 2) {
        aboveAnchor.push(item);
      } else {
        belowAnchor.push(item);
      }
    }

    if (aboveAnchor.length > 0) {
      const last = aboveAnchor[aboveAnchor.length - 1];
      const fixedBelowLast = anchor.pinToBottom
        ? Math.max(0, scrollContentBottom - last.rowBottom)
        : Math.max(0, anchorY - last.rowBottom);
      const availableAbove = anchor.pinToBottom ? viewHeight : Math.max(0, anchorY - viewTop);
      let budget = Math.max(0, availableAbove - fixedBelowLast) + VIEWPORT_BUDGET_MARGIN_PX;

      for (let i = aboveAnchor.length - 1; i >= 0; i--) {
        if (i < aboveAnchor.length - 1) {
          const fixedBetween = Math.max(0, aboveAnchor[i + 1].rowTop - aboveAnchor[i].rowBottom);
          budget = Math.max(0, budget - fixedBetween);
        }
        const item = aboveAnchor[i];
        if (item.entry.keepBodyOpen) {
          budget = Math.max(0, budget - item.fullBodyHeight);
        } else if (budget <= 0) {
          item.maxBodyHeight = 0;
          if (!item.entry.collapsing) {
            item.skipHeaderCollapse = true;
          } else {
            item.snapCollapsed = true;
          }
        } else {
          const capped = Math.min(item.fullBodyHeight, Math.ceil(budget));
          if (capped < item.fullBodyHeight) {
            item.maxBodyHeight = capped;
            item.bottomAlign = true;
          }
          budget = Math.max(0, budget - capped);
        }
      }
    }

    if (belowAnchor.length > 0) {
      const first = belowAnchor[0];
      const fixedAboveFirst = Math.max(0, first.rowTop - anchorY);
      let budget = Math.max(0, (viewBottom - anchorY) - fixedAboveFirst) + VIEWPORT_BUDGET_MARGIN_PX;

      for (let i = 0; i < belowAnchor.length; i++) {
        if (i > 0) {
          const fixedBetween = Math.max(0, belowAnchor[i].rowTop - belowAnchor[i - 1].rowBottom);
          budget = Math.max(0, budget - fixedBetween);
        }
        const item = belowAnchor[i];
        if (item.entry.keepBodyOpen) {
          budget = Math.max(0, budget - item.fullBodyHeight);
        } else if (budget <= 0) {
          item.maxBodyHeight = 0;
          if (!item.entry.collapsing) {
            item.skipHeaderCollapse = true;
          } else {
            item.snapCollapsed = true;
          }
        } else {
          const capped = Math.min(item.fullBodyHeight, Math.ceil(budget));
          if (capped < item.fullBodyHeight) {
            item.maxBodyHeight = capped;
          }
          budget = Math.max(0, budget - capped);
        }
      }
    }
  }

  // Pass 2 (WRITE ONLY): apply initial frame heights for every row together.
  const initialEased = lastAppliedEased;
  for (const item of measured) {
    const previous = previousTransitionRows.get(item.entry.bodyTrack);
    if (previous && previous.collapsing !== item.entry.collapsing &&
      !previous.keepBodyOpen && !item.entry.keepBodyOpen && item.entry.bodyTrack.style.height) {
      // Reversals keep the original viewport allocation. Re-budgeting from
      // partially collapsed geometry can classify a still-visible row as
      // offscreen and snap its retained presentation to zero.
      item.maxBodyHeight = previous.maxBodyHeight;
      item.bottomAlign = previous.bottomAlign;
      item.skipHeaderCollapse = previous.maxBodyHeight === 0 && !item.entry.collapsing;
      item.snapCollapsed = previous.maxBodyHeight === 0 && item.entry.collapsing;
    }
    const bodyHeight = item.bottomAlign ? clippedBodyHeight(item.fullBodyHeight, item.maxBodyHeight)
      : Math.min(item.fullBodyHeight, item.maxBodyHeight);
    const active: ActiveTransitionRow = {
      headerTrack: item.entry.headerTrack,
      headerInner: item.entry.headerInner,
      bodyTrack: item.entry.bodyTrack,
      bodyInner: item.entry.bodyInner,
      headerHeight: item.headerHeight,
      bodyHeight,
      maxBodyHeight: item.maxBodyHeight,
      bottomAlign: item.bottomAlign,
      skipHeaderCollapse: item.skipHeaderCollapse,
      snapCollapsed: item.snapCollapsed,
      collapsing: item.entry.collapsing,
      keepBodyOpen: item.entry.keepBodyOpen,
      lastHeaderHeight: -1,
      lastBodyHeight: -1,
      // A second click can reverse a global toggle before it settles. The
      // retained tracks still carry the presentation of the previous frame;
      // continue from it instead of snapping to the opposite endpoint.
      startHeaderHeight: parseFloat(item.entry.headerTrack?.style.height ?? "") || 0,
      startBodyHeight: parseFloat(item.entry.bodyTrack.style.height) || 0,
    };
    if (!item.entry.headerTrack?.style.height) active.startHeaderHeight = active.collapsing ? 0 : active.headerHeight;
    if (!item.entry.bodyTrack.style.height) active.startBodyHeight = active.collapsing ? active.bodyHeight : 0;
    if (active.bottomAlign && !active.keepBodyOpen) {
      active.bodyTrack.style.display = "flex";
      active.bodyTrack.style.flexDirection = "column";
      active.bodyTrack.style.justifyContent = "flex-end";
    } else {
      active.bodyTrack.style.display = "";
      active.bodyTrack.style.flexDirection = "";
      active.bodyTrack.style.justifyContent = "";
    }
    if (active.keepBodyOpen) {
      active.bodyTrack.style.height = "";
      active.bodyTrack.style.visibility = "";
    }
    applyRowAt(active, initialEased);
    item.entry.active = active;
    previousTransitionRows.set(active.bodyTrack, active);
    activeTransitionRows.add(active);
  }

  if (transitionStartedAt === 0) {
    let totalAnimatedPx = 0;
    for (const row of activeTransitionRows) {
      if (!row.keepBodyOpen && !row.skipHeaderCollapse && !row.snapCollapsed) {
        totalAnimatedPx += row.bodyHeight;
      }
    }
    transitionDurationMs = resolveCardsTransitionDuration(totalAnimatedPx);
    transitionSoftness = totalAnimatedPx <= 220 ? 0 : Math.min(1, (totalAnimatedPx - 220) / 380);
  }

  if (syncAnchor) {
    syncTransitionAnchorScroll(false);
  }
  if (activeTransitionRows.size > 0 && transitionRafId === null) {
    transitionRafId = requestAnimationFrame(tickCardsTransition);
  }
}

type LiveExpandPreparer = () => Promise<void> | void;
const liveExpandPreparers = new Set<LiveExpandPreparer>();
export const LIVE_EXPAND_PREFETCH_WAIT_MS = 180;

/** Register a live summary-projected transcript that can upgrade to full output
 * before the global "Expand cards" animation starts, preventing streaming CoT
 * cards from expanding as empty shimmer and flashing when full output arrives. */
export function registerLiveExpandPreparer(prepare: LiveExpandPreparer): () => void {
  liveExpandPreparers.add(prepare);
  return () => {
    liveExpandPreparers.delete(prepare);
  };
}

/** Pre-warm any live summary-projected transcripts before starting a global
 * expand transition. Returns `null` synchronously when nothing needs upgrading. */
export function prepareLiveCardsExpand(maxWaitMs = LIVE_EXPAND_PREFETCH_WAIT_MS): Promise<void> | null {
  if (liveExpandPreparers.size === 0) return null;
  const tasks: Array<Promise<unknown>> = [];
  for (const prepare of [...liveExpandPreparers]) {
    try {
      const result = prepare();
      if (result && typeof (result as Promise<unknown>).then === "function") {
        tasks.push(result);
      }
    } catch {
      // Best-effort pre-warm; expand animation still proceeds.
    }
  }
  if (tasks.length === 0) return null;
  return new Promise<void>(resolve => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(finish, maxWaitMs);
    void Promise.allSettled(tasks).then(finish);
  });
}

export function hasActiveCardsTransitionAnchor() {
  return activeTransitionAnchor !== null;
}

function detachCardsTransitionAnchor() {
  if (!activeTransitionAnchor) return;
  activeTransitionAnchor.cleanup();
  activeTransitionAnchor = null;
}

export function cancelCardsTransitionAnchor() {
  if (transitionRafId !== null) {
    cancelAnimationFrame(transitionRafId);
    transitionRafId = null;
  }
  if (transitionCompleteRafId !== null) {
    cancelAnimationFrame(transitionCompleteRafId);
    transitionCompleteRafId = null;
  }
  transitionOnComplete = null;
  transitionGeneration += 1;
  transitionStartedAt = 0;
  transitionDurationMs = CARDS_TRANSITION_DURATION_MS;
  transitionSoftness = 0;
  transitionTailCardLimit = null;
  awaitingFirstPaint = false;
  lastAppliedEased = 0;
  detachCardsTransitionAnchor();
}

export function syncCardsTransitionAnchorScroll() {
  flushPendingTransitionRows(false);
  syncTransitionAnchorScroll(false);
}

export function finishCardsTransitionAnchor() {
  const anchor = activeTransitionAnchor;
  if (!anchor) return;
  anchor.tailRoom = 0;
  anchor.scroller.style.removeProperty(TAIL_ROOM);
  syncTransitionAnchorScroll(true);
  queueMicrotask(() => {
    if (activeTransitionAnchor !== anchor) return;
    syncTransitionAnchorScroll(true);
  });
  requestAnimationFrame(() => {
    if (activeTransitionAnchor !== anchor) return;
    syncTransitionAnchorScroll(true);
    requestAnimationFrame(() => {
      if (activeTransitionAnchor !== anchor) return;
      syncTransitionAnchorScroll(true);
      cancelCardsTransitionAnchor();
    });
  });
}

export function beginCardsTransitionAnchor(
  scroller: HTMLElement | null,
  trigger: HTMLElement | null,
  pinToBottom: boolean,
  onComplete?: () => void,
  onUserInterrupt?: () => void,
) {
  const previous = activeTransitionAnchor;
  const targetTop = trigger?.getBoundingClientRect().top ?? 0;
  const carriedRoom = pinToBottom && scroller && previous?.scroller === scroller && previous.tailRoom
    ? Math.max(0, scroller.scrollTop - (scroller.scrollHeight - scroller.clientHeight - previous.tailRoom)) : 0;
  cancelCardsTransitionAnchor();
  transitionStartedAt = 0;
  awaitingFirstPaint = true;
  lastAppliedEased = 0;
  transitionOnComplete = onComplete ?? null;
  transitionGeneration += 1;
  // Only a bottom-pinned transition is guaranteed to show the tail of an
  // oversized group. Hold this limit for the whole animation even if a reader
  // gesture releases the scroll anchor partway through it.
  if (pinToBottom && scroller?.clientHeight) {
    transitionTailCardLimit = 1 + Math.ceil((scroller.clientHeight + VIEWPORT_BUDGET_MARGIN_PX) / MIN_TRANSITION_CARD_STRIDE_PX);
  }
  if (scroller) {
    // User scroll/touch/pointer interrupts only the scroll anchor so the user
    // immediately regains scroll control while the 260ms row transition still
    // finishes cleanly instead of freezing half-open until the fallback timer.
    if (carriedRoom) scroller.style.setProperty(TAIL_ROOM, `${carriedRoom}px`);
    const cancel = (event: Event) => {
      // Clicking the same footer reverses the transition; keep its displayed
      // scroll range intact between pointerdown and the next click handler.
      if (event.type === "pointerdown" && event.target instanceof Node && trigger?.contains(event.target)) return;
      detachCardsTransitionAnchor();
      onUserInterrupt?.();
    };
    scroller.addEventListener("wheel", cancel, { passive: true, once: true });
    scroller.addEventListener("touchmove", cancel, { passive: true, once: true });
    scroller.addEventListener("pointerdown", cancel, { passive: true });
    // Live streaming output (assistant text wraps, new rows, growing cards) can
    // resize the conversation between animation frames while GraphWorkbench's
    // own auto-scroll is suppressed. Compensate synchronously before paint so
    // the anchored footer/trigger never drops for a frame and snaps back.
    const observer = typeof ResizeObserver === "function"
      ? new ResizeObserver(() => {
        // The animation clock already updates a bottom-pinned scroll position
        // once per frame. A second ResizeObserver writer can run before/after
        // that frame and alternate between two scrollHeight snapshots, making
        // text around a summary row visibly shake while output streams.
        if (!activeTransitionAnchor?.pinToBottom) syncTransitionAnchorScroll(true);
      })
      : null;
    if (observer) {
      observer.observe(scroller);
      if (scroller.firstElementChild) observer.observe(scroller.firstElementChild);
    }
    activeTransitionAnchor = {
      scroller,
      trigger,
      pinToBottom,
      targetTop,
      carriedRoom,
      tailRoom: carriedRoom,
      startScroll: scroller.scrollTop,
      startBias: 0,
      cleanup: () => {
        scroller.style.removeProperty(TAIL_ROOM);
        observer?.disconnect();
        scroller.removeEventListener("wheel", cancel);
        scroller.removeEventListener("touchmove", cancel);
        scroller.removeEventListener("pointerdown", cancel);
      },
    };
  }
  // Always schedule a tick so even transitions with zero visible summary rows
  // complete promptly instead of waiting for a fallback timeout.
  if (transitionRafId === null) {
    transitionRafId = requestAnimationFrame(tickCardsTransition);
  }
}

function tickCardsTransition(now: number) {
  transitionRafId = null;
  flushPendingTransitionRows(false);
  if (activeTransitionRows.size === 0) {
    if (transitionOnComplete) {
      const done = transitionOnComplete;
      transitionOnComplete = null;
      done();
    }
    return;
  }
  if (awaitingFirstPaint) {
    // Frame 0 (eased = 0) was applied in useLayoutEffect and has not painted yet.
    // Let the browser finish Frame 0's style/layout/paint before starting the
    // animation clock so newly mounted cards never skip the start of the curve.
    awaitingFirstPaint = false;
    prepareTransitionTailRoom();
    syncTransitionAnchorScroll(false);
    transitionRafId = requestAnimationFrame(tickCardsTransition);
    return;
  }
  if (transitionStartedAt === 0) {
    transitionStartedAt = now - 16;
  }
  const elapsed = Math.max(0, now - transitionStartedAt);
  const progress = Math.min(1, elapsed / transitionDurationMs);
  const eased = easeCardsTransition(progress, transitionSoftness);
  lastAppliedEased = eased;

  // Pass 1 (READ ONLY): refresh live target heights so a streaming thinking
  // card or newly arrived tool call mid-expand never snaps at idle handoff.
  // Keep collapsing body heights fixed so shrinking cards never bounce larger.
  for (const row of activeTransitionRows) {
    if (row.skipHeaderCollapse || row.snapCollapsed) continue;
    if (!row.collapsing && !row.keepBodyOpen) {
      const liveBodyH = row.bodyInner.getBoundingClientRect().height;
      const boundedBodyH = row.bottomAlign ? clippedBodyHeight(liveBodyH, row.maxBodyHeight) : Math.min(liveBodyH, row.maxBodyHeight);
      if (boundedBodyH > 0) row.bodyHeight = boundedBodyH;
    } else if (row.collapsing && row.headerInner) {
      const liveHeaderH = row.headerInner.getBoundingClientRect().height;
      if (liveHeaderH > 0) row.headerHeight = liveHeaderH;
    }
  }

  const rows = [...activeTransitionRows].sort((a, b) =>
    a.bodyTrack.compareDocumentPosition(b.bodyTrack) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1);
  const anchor = activeTransitionAnchor;
  if (anchor && !anchor.pinToBottom && anchor.trigger?.isConnected) {
    // The footer is fixed for a reader away from the bottom. Round edges
    // outward from it, so offsets on either side use the same fixed origin.
    const trigger = anchor.trigger;
    const below = rows.findIndex(row => trigger.compareDocumentPosition(row.bodyTrack) & Node.DOCUMENT_POSITION_FOLLOWING);
    const split = below === -1 ? rows.length : below;
    const roundUp = roundTrackEdges(0, -1);
    for (let i = split - 1; i >= 0; i--) applyRowAt(rows[i], eased, roundUp, true);
    const roundDown = roundTrackEdges();
    for (let i = split; i < rows.length; i++) applyRowAt(rows[i], eased, roundDown);
  } else {
    // Use the scroll phase before rounding it to a browser scroll position.
    // In viewport coordinates each edge then rounds once, even when the
    // tracks and scrollTop are moving in opposite directions.
    const overflow = anchor?.pinToBottom ? anchor.scroller.scrollHeight - anchor.scroller.clientHeight : 0;
    const scrollTop = anchor && (anchor.tailRoom > 0 || overflow > 0) ? interpolatedScrollTop(anchor, overflow, eased) : 0;
    const roundHeight = anchor?.tailRoom
      ? roundTrackEdges(anchor.startScroll - scrollTop, 1, true)
      : roundTrackEdges(-scrollTop);
    for (const row of rows) applyRowAt(row, eased, roundHeight);
  }
  syncTransitionAnchorScroll(false);

  if (progress < 1 && activeTransitionRows.size > 0) {
    transitionRafId = requestAnimationFrame(tickCardsTransition);
  } else if (progress >= 1 && transitionOnComplete) {
    const done = transitionOnComplete;
    const gen = transitionGeneration;
    transitionOnComplete = null;
    // Let the final `eased = 1` frame paint before switching to `"idle"`.
    transitionCompleteRafId = requestAnimationFrame(() => {
      transitionCompleteRafId = null;
      if (transitionGeneration === gen) done();
    });
  }
}

function registerCardsTransitionRow(entry: PendingTransitionRow): () => void {
  pendingTransitionRows.add(entry);
  if (!pendingFlushScheduled) {
    pendingFlushScheduled = true;
    queueMicrotask(() => {
      pendingFlushScheduled = false;
      flushPendingTransitionRows(true);
    });
  }
  if (transitionRafId === null) {
    transitionRafId = requestAnimationFrame(tickCardsTransition);
  }
  return () => {
    pendingTransitionRows.delete(entry);
    if (entry.active) {
      activeTransitionRows.delete(entry.active);
      entry.active = null;
    }
    if (activeTransitionRows.size === 0 && pendingTransitionRows.size === 0 && transitionRafId !== null && !transitionOnComplete) {
      cancelAnimationFrame(transitionRafId);
      transitionRafId = null;
    }
  };
}

// If no summary track reveals this notice, give it its own track on the same clock.
export function NoticeTransitionRow({ transitionPhase = "idle", ...props }: React.ComponentProps<typeof TranscriptNoticeCard> & {
  transitionPhase?: CardsTransitionPhase;
}) {
  const trackRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  const transitioning = transitionPhase !== "idle";
  useLayoutEffect(() => {
    const bodyTrack = trackRef.current;
    const bodyInner = innerRef.current;
    if (!transitioning || !bodyTrack || !bodyInner) return;
    const unregister = registerCardsTransitionRow({
      bodyTrack, bodyInner, collapsing: transitionPhase === "collapsing", keepBodyOpen: false, active: null,
    });
    return () => {
      unregister();
      bodyTrack.style.height = "";
      bodyTrack.style.visibility = "";
      bodyTrack.style.display = "";
      bodyTrack.style.flexDirection = "";
      bodyTrack.style.justifyContent = "";
    };
  }, [transitionPhase, transitioning]);
  return <div ref={trackRef} inert={transitioning} style={transitioning ? { overflow: "clip" } : undefined}>
    <div ref={innerRef} style={{ flexShrink: 0 }}>
      <TranscriptNoticeCard {...props} animateAppear={transitioning ? false : props.animateAppear} />
    </div>
  </div>;
}

function renderSummaryIcon(icon: ActivitySummaryIcon) {
  switch (icon) {
    case "folder":
      return <Folder size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "search":
      return <Search size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "read":
      return <FileText size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "write":
      return <FileCode size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "edit":
      return <FileEdit size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "terminal":
      return <SquareTerminal size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "web":
      return <Globe size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "graph":
      return <Network size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "compaction":
      return <Layers size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "error":
      return <AlertCircle size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    case "thinking":
      return <Sparkles size={14} strokeWidth={1.85} className="activity-summary-icon" />;
    default:
      return <Wrench size={14} strokeWidth={1.85} className="activity-summary-icon" />;
  }
}

const SummaryChildCard = memo(function SummaryChildCard({
  item,
  expanded,
  defaultThinkingExpanded = false,
  showNotices = false,
  revealNoticeSeparately = false,
  onExpandedChange,
}: {
  item: TranscriptItem;
  expanded?: boolean;
  defaultThinkingExpanded?: boolean;
  showNotices?: boolean;
  revealNoticeSeparately?: boolean;
  onExpandedChange: (id: string, expanded: boolean, card?: HTMLElement) => void;
}) {
  const expand = useCallback(
    (value: boolean, card?: HTMLElement) => onExpandedChange(item.id, value, card),
    [item.id, onExpandedChange],
  );
  if (item.type === "notice") {
    return revealNoticeSeparately
      ? <NoticeTransitionRow item={item} expanded={expanded} onExpandedChange={expand} transitionPhase="expanding" />
      : <TranscriptNoticeCard item={item} expanded={expanded} onExpandedChange={expand} animateAppear={false} />;
  }
  if (item.type === "tool_call") {
    return <ToolCallCard item={item} expanded={expanded} onExpandedChange={expand} animateAppear={false} />;
  }
  if (item.type === "compaction") {
    return <CompactedCard item={item} showCost={showNotices} expanded={expanded} onExpandedChange={expand} animateAppear={false} />;
  }
  if (item.type === "thinking") {
    return (
      <ThinkingCard
        item={item}
        isStreaming={item.status === "running"}
        title="Chain of Thought"
        defaultExpanded={item.defaultExpanded ?? (defaultThinkingExpanded || item.status === "running")}
        autoExpandWhileStreaming={true}
        expanded={expanded}
        onExpandedChange={expand}
        animateAppear={false}
      />
    );
  }
  if (item.errorItems || ((item.type === "text" || item.type === "system") && (item.isError || item.status === "error"))) {
    return <TranscriptErrorCard item={item} expanded={expanded} onExpandedChange={expand} />;
  }
  return null;
});

export const ActivitySummaryRow: React.FC<ActivitySummaryRowProps> = memo(({
  item,
  expanded,
  transitionPhase = "idle",
  defaultThinkingExpanded = false,
  showNotices = false,
  getChildExpanded,
  onExpandedChange,
  onChildResize,
  onChildExpandedChange,
}) => {
  const rowRef = useRef<HTMLDivElement>(null);
  const headerTrackRef = useRef<HTMLDivElement>(null);
  const headerInnerRef = useRef<HTMLDivElement>(null);
  const bodyTrackRef = useRef<HTMLDivElement>(null);
  const bodyInnerRef = useRef<HTMLDivElement>(null);
  const reduceMotion = useReducedMotion();
  const [localExpanded, setLocalExpanded] = useState(false);
  const [childExpanded, setChildExpanded] = useState<Map<string, boolean>>(() => new Map());
  const collapseSnapshotRef = useRef<{ items: readonly TranscriptItem[]; summaryOpen?: boolean } | null>(null);
  const collapseSnapshotPhaseRef = useRef<CardsTransitionPhase>("idle");
  if (transitionPhase === "collapsing" && collapseSnapshotPhaseRef.current !== "collapsing") {
    collapseSnapshotRef.current = { items: item.summaryItems ?? [], summaryOpen: item.summaryOpen };
    collapseSnapshotPhaseRef.current = "collapsing";
  }
  const transitionSnapshot = transitionPhase === "collapsing" ? collapseSnapshotRef.current : null;
  useLayoutEffect(() => {
    if (transitionPhase !== "collapsing") {
      collapseSnapshotRef.current = null;
      collapseSnapshotPhaseRef.current = transitionPhase;
    }
  }, [transitionPhase]);
  const isExpanded = expanded ?? localExpanded;

  const items = transitionSnapshot?.items ?? item.summaryItems ?? [];
  const summaryOpen = transitionSnapshot?.summaryOpen ?? item.summaryOpen;
  const summary = useMemo(
    () => summarizeActivityGroup(items, undefined, { isOpen: summaryOpen }),
    [items, summaryOpen],
  );
  const isGlobalTransition = !reduceMotion && (transitionPhase === "collapsing" || transitionPhase === "expanding");
  const isCollapsingTransition = transitionPhase === "collapsing";
  const keepBodyExpanded = !reduceMotion && transitionPhase === "expanding" && isExpanded;
  // Read the previous commit's value during render but only advance it in a
  // layout effect: mutating a ref while rendering makes React StrictMode's
  // second render see `wasGlobalTransition === false`, so the settled body
  // would replay its own collapse animation after the global one finished.
  const prevGlobalTransitionRef = useRef(isGlobalTransition);
  const wasGlobalTransition = prevGlobalTransitionRef.current;
  useLayoutEffect(() => {
    prevGlobalTransitionRef.current = isGlobalTransition;
  });

  useLayoutEffect(() => {
    if (transitionPhase === "collapsing") setLocalExpanded(false);
  }, [transitionPhase]);

  useLayoutEffect(() => {
    const headerTrack = headerTrackRef.current;
    const headerInner = headerInnerRef.current;
    const bodyTrack = bodyTrackRef.current;
    const bodyInner = bodyInnerRef.current;
    if (!isGlobalTransition) {
      if (headerTrack) {
        headerTrack.style.height = "";
      }
      if (bodyTrack) {
        bodyTrack.style.height = "";
        bodyTrack.style.visibility = "";
        bodyTrack.style.display = "";
        bodyTrack.style.flexDirection = "";
        bodyTrack.style.justifyContent = "";
      }
      return;
    }
    if (!headerTrack || !headerInner || !bodyTrack || !bodyInner) return;

    return registerCardsTransitionRow({
      headerTrack,
      headerInner,
      bodyTrack,
      bodyInner,
      collapsing: isCollapsingTransition,
      keepBodyOpen: keepBodyExpanded,
      active: null,
    });
  }, [isGlobalTransition, isCollapsingTransition, keepBodyExpanded]);

  const toggleExpanded = useCallback(() => {
    if (isGlobalTransition) return;
    const next = !isExpanded;
    setLocalExpanded(next);
    onExpandedChange?.(next, rowRef.current ?? undefined);
  }, [isExpanded, isGlobalTransition, onExpandedChange]);

  const handleChildExpanded = useCallback((id: string, next: boolean, card?: HTMLElement) => {
    setChildExpanded(previous => {
      const updated = new Map(previous);
      updated.set(id, next);
      return updated;
    });
    const child = items.find(entry => entry.id === id);
    if (child) onChildExpandedChange?.(child, next, card);
    onChildResize?.(next, card);
  }, [items, onChildExpandedChange, onChildResize]);

  const headerButton = (
    <button
      type="button"
      className="activity-summary-trigger"
      data-testid="activity-summary-trigger"
      onClick={toggleExpanded}
      onMouseDown={(event) => {
        // Match ThinkingCard / ToolCallCard: clicking a summary toggle must not steal composer focus.
        event.preventDefault();
      }}
      aria-expanded={isExpanded}
    >
      <span className="activity-summary-icon-wrap" aria-hidden="true">
        {renderSummaryIcon(summary.icon)}
      </span>
      <span className="activity-summary-text">{summary.text}</span>
      {isExpanded ? <ChevronDown
        size={13}
        className="activity-summary-chevron"
        aria-hidden="true"
      /> : <ChevronRight
        size={13}
        className="activity-summary-chevron"
        aria-hidden="true"
      />}
    </button>
  );

  const renderCards = () => {
    // The transition track clips the leading portion of a tall group. Avoid
    // remounting and measuring all those offscreen cards just to clip them again.
    const visibleCards = isGlobalTransition && !keepBodyExpanded && transitionTailCardLimit !== null
      && items.length > transitionTailCardLimit ? items.slice(-transitionTailCardLimit) : items;
    return <div className="activity-summary-cards" data-testid="activity-summary-cards">
      {visibleCards.map((child) => (child.type !== "notice" || isGlobalTransition) && (
        <SummaryChildCard
          key={child.id}
          item={child}
          expanded={childExpanded.get(child.id) ?? getChildExpanded?.(child.id)}
          defaultThinkingExpanded={defaultThinkingExpanded}
          showNotices={showNotices}
          revealNoticeSeparately={child.type === "notice" && keepBodyExpanded}
          onExpandedChange={handleChildExpanded}
        />
      ))}
    </div>;
  };

  return (
    <div
      ref={rowRef}
      className={`activity-summary-row${isExpanded ? " expanded" : ""}${summary.isRunning ? " running" : ""}${summary.icon === "error" ? " has-error" : ""}${transitionPhase !== "idle" ? ` ${transitionPhase}` : ""}`}
      data-testid="activity-summary-row"
      data-transition={transitionPhase !== "idle" ? transitionPhase : undefined}
    >
      <div
        ref={headerTrackRef}
        className={isGlobalTransition ? "activity-summary-header-track" : undefined}
        style={isGlobalTransition
          // Clip without fading or promoting the summary to a different raster
          // layer: its label and icon must keep their settled pixel origin.
          ? { width: "100%", minWidth: 0, overflow: "clip", pointerEvents: "none" }
          : { width: "100%", minWidth: 0 }}
      >
        <div
          ref={headerInnerRef}
          style={{
            width: "100%",
            minWidth: 0,
            display: "flex",
            ...(keepBodyExpanded ? { paddingBottom: 8 } : {}),
          }}
        >
          {headerButton}
        </div>
      </div>
      <div
        ref={bodyTrackRef}
        className={isGlobalTransition ? "activity-summary-body-track" : undefined}
        style={isGlobalTransition
          // Clip the already-laid-out cards. Fading the entire track rasterizes
          // its glyphs on a separate pixel grid during the reveal at fractional DPI.
          // Keep the card shadow inside the reveal's paint bounds without
          // adding layout height (which would shift neighbouring replies).
          ? { width: "100%", minWidth: 0, overflow: "clip", overflowClipMargin: "6px" }
          : { width: "100%", minWidth: 0 }}
      >
        <div ref={bodyInnerRef} style={{ width: "100%", minWidth: 0, flexShrink: 0 }}>
          <CollapsibleCardBody
            expanded={isGlobalTransition ? true : isExpanded}
            durationMs={isGlobalTransition || wasGlobalTransition ? 0 : CARDS_TRANSITION_DURATION_MS}
            clampToViewport={true}
          >
            {renderCards}
          </CollapsibleCardBody>
        </div>
      </div>
    </div>
  );
});

ActivitySummaryRow.displayName = "ActivitySummaryRow";
export default ActivitySummaryRow;

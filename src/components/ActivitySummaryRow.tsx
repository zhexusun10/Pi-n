import React, { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useReducedMotion } from "motion/react";
import {
  TRANSCRIPT_CONTENT_GROWTH_EVENT,
  TRANSCRIPT_FINAL_OUTPUT_EVENT,
  TRANSCRIPT_SCROLL_ADJUSTED_EVENT,
} from "../services/transcriptScroll";
import { quantizeTransitionStep, scrollPixelStep } from "../services/pixelQuantization";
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
const CARDS_COLLAPSE_MIN_DURATION_MS = 160;
const CARDS_COLLAPSE_RAMP_START_PX = 48;
const LIVE_GROWTH_MIN_DURATION_MS = 80;
const LIVE_GROWTH_MAX_DURATION_MS = 180;
const LIVE_GROWTH_MAX_EXTEND_MS = 160;
const VIEWPORT_BUDGET_MARGIN_PX = 28;
// A conservative lower bound for a full header plus the list gap. Keep enough
// cards to cover the entire clipped track even when all their bodies are folded.
const MIN_TRANSITION_CARD_STRIDE_PX = 24;

function resolveCardsTransitionDuration(totalAnimatedPx: number, collapsing = false): number {
  if (collapsing && totalAnimatedPx < 260) {
    if (totalAnimatedPx <= CARDS_COLLAPSE_RAMP_START_PX) return CARDS_COLLAPSE_MIN_DURATION_MS;
    const ratio = (totalAnimatedPx - CARDS_COLLAPSE_RAMP_START_PX) / (260 - CARDS_COLLAPSE_RAMP_START_PX);
    return Math.round(
      CARDS_COLLAPSE_MIN_DURATION_MS +
      (CARDS_TRANSITION_DURATION_MS - CARDS_COLLAPSE_MIN_DURATION_MS) * ratio,
    );
  }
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
  root?: HTMLDivElement;
  headerTrack?: HTMLDivElement;
  headerInner?: HTMLDivElement;
  bodyClip?: HTMLDivElement;
  bodyTrack: HTMLDivElement;
  bodyInner: HTMLDivElement;
  collapsing: boolean;
  keepBodyOpen: boolean;
  collapseGap?: boolean;
  active: ActiveTransitionRow | null;
};

type ActiveTransitionRow = {
  root?: HTMLElement;
  headerTrack?: HTMLDivElement;
  headerInner?: HTMLDivElement;
  bodyClip?: HTMLDivElement;
  bodyTrack: HTMLDivElement;
  bodyInner: HTMLDivElement;
  headerHeight: number;
  trailingDetailsGap: number;
  bodyHeight: number;
  liveTargetBodyHeight: number;
  liveTargetStartHeight: number;
  liveTargetStartedAt: number;
  liveTargetDurationMs: number;
  fullBodyHeight: number;
  maxBodyHeight: number;
  bottomAlign: boolean;
  skipHeaderCollapse: boolean;
  snapCollapsed: boolean;
  collapsing: boolean;
  keepBodyOpen: boolean;
  collapseGap: number;
  gapSide: "top" | "bottom" | null;
  lastHeaderHeight: number;
  lastBodyHeight: number;
  lastGapOffset: number;
  startHeaderHeight: number;
  startBodyHeight: number;
  startGapOffset: number;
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
  targetScroll: number | null;
  cleanup: () => void;
};
const TAIL_ROOM = "--cards-transition-tail-room";
// Cross-browser shadow headroom (covers both `--card-shadow` and 14px active
// card glow) applied via padding + negative margin on `bodyClip` instead of
// `overflow-clip-margin`, which Safari/WKWebView ignores.
const SHADOW_CLIP_PAD_PX = 16;
const COLLAPSE_SLIT_FADE_PX = 16;
const TRAILING_SUMMARY_DETAILS_GAP_PX = 4;
let activeTransitionAnchor: CardsTransitionAnchor | null = null;

function noticeGapTarget(root: HTMLElement): HTMLElement {
  return root.parentElement?.hasAttribute("data-transcript-id") ? root.parentElement : root;
}

function resolveTrailingDetailsGap(root?: HTMLElement): number {
  if (!root) return 0;
  const rowEl = noticeGapTarget(root);
  if (rowEl.nextElementSibling) return 0;
  const panel = rowEl === root
    ? root.parentElement
    : rowEl.closest<HTMLElement>(".serial-execution-panel, .planning-activity, .planner-transcript");
  const next = panel?.nextElementSibling;
  if (next instanceof HTMLElement && next.classList.contains("workspace-details")) {
    return TRAILING_SUMMARY_DETAILS_GAP_PX;
  }
  return 0;
}

function resolveRowCollapseGap(root?: HTMLElement): { target?: HTMLElement; gap: number; side: "top" | "bottom" | null } {
  if (!root) return { gap: 0, side: null };
  const rowEl = noticeGapTarget(root);
  const listEl = rowEl.parentElement;
  if (!listEl) return { gap: 0, side: null };
  const gap = Math.round(parseFloat(getComputedStyle(listEl).rowGap) || 0);
  if (gap <= 0) return { gap: 0, side: null };
  const isFlowSibling = (el: Element | null) => Boolean(el && !el.hasAttribute("data-transcript-source-start"));
  for (let prev = rowEl.previousElementSibling; prev; prev = prev.previousElementSibling) {
    if (isFlowSibling(prev)) return { target: rowEl, gap, side: "top" };
  }
  for (let next = rowEl.nextElementSibling; next; next = next.nextElementSibling) {
    if (isFlowSibling(next)) return { target: rowEl, gap, side: "bottom" };
  }
  return { gap: 0, side: null };
}

function syncBodyClip(row: ActiveTransitionRow, headerHeight: number, bodyHeight: number) {
  const clip = row.bodyClip;
  if (!clip || row.keepBodyOpen) return;
  if (bodyHeight <= 0) {
    clip.style.overflow = "clip";
    clip.style.visibility = "hidden";
    clip.style.opacity = "";
    clip.style.padding = "";
    clip.style.margin = "";
    return;
  }
  clip.style.visibility = "";
  const bottomClipped = !row.bottomAlign && row.fullBodyHeight > row.bodyHeight + 0.5;
  const topFree = !row.bottomAlign && (!row.headerTrack || headerHeight <= 0.5);
  const bottomFree = !row.bottomAlign && !bottomClipped && bodyHeight >= row.bodyHeight - 0.5;
  if (topFree && bottomFree) {
    // Fully revealed unclipped track: drop clipping entirely so cards, borders,
    // and shadows match the settled idle transcript bit-for-bit across handoff.
    clip.style.overflow = "visible";
    clip.style.opacity = "";
    clip.style.padding = "";
    clip.style.margin = "";
    return;
  }
  clip.style.overflow = "clip";
  // Expand the clip box into the surrounding whitespace only where a card edge
  // is actually present: sides whenever visible, top once the summary header
  // closes, and bottom when the last card's bottom border sits at the clip edge.
  // During collapse, tuck the bottom shadow padding and gently dissolve only
  // the final <16px slit so the disappearing card border never flickers.
  const padTop = topFree ? SHADOW_CLIP_PAD_PX : 0;
  const wantBottomPad = row.bottomAlign || (!bottomClipped && bodyHeight >= row.bodyHeight - 0.5);
  const padBottom = wantBottomPad
    ? (row.collapsing ? Math.min(SHADOW_CLIP_PAD_PX, Math.round(bodyHeight)) : SHADOW_CLIP_PAD_PX)
    : 0;
  clip.style.padding = `${padTop}px ${SHADOW_CLIP_PAD_PX}px ${padBottom}px`;
  clip.style.margin = `${-padTop}px ${-SHADOW_CLIP_PAD_PX}px ${-padBottom}px`;
  if (row.collapsing && bodyHeight < COLLAPSE_SLIT_FADE_PX) {
    clip.style.opacity = Math.max(0, bodyHeight / COLLAPSE_SLIT_FADE_PX).toFixed(3);
  } else if (clip.style.opacity) {
    clip.style.opacity = "";
  }
}

function writeRowHeights(
  row: ActiveTransitionRow,
  nextHeader: number,
  nextBody: number,
  nextGapOffset = row.collapseGap,
  releaseExpandedHeight = false,
) {
  const safeHeader = Math.max(0, nextHeader);
  const safeBody = Math.max(0, nextBody);
  if (row.headerTrack && safeHeader !== row.lastHeaderHeight) {
    row.headerTrack.style.height = `${safeHeader}px`;
    row.lastHeaderHeight = safeHeader;
  }
  if (!row.keepBodyOpen) {
    const canReleaseHeight = releaseExpandedHeight && !row.collapsing && !row.bottomAlign &&
      row.fullBodyHeight <= row.bodyHeight + 0.5 && safeBody >= row.bodyHeight - 0.5 &&
      (!row.headerTrack || safeHeader <= 0.5);
    if (canReleaseHeight) {
      if (row.bodyTrack.style.height !== "") row.bodyTrack.style.height = "";
      row.lastBodyHeight = safeBody;
    } else if (safeBody !== row.lastBodyHeight) {
      row.bodyTrack.style.height = `${safeBody}px`;
      row.lastBodyHeight = safeBody;
    }
    row.bodyTrack.style.visibility = safeBody > 0 ? "" : "hidden";
    syncBodyClip(row, safeHeader, safeBody);
  }
  if (row.root && row.collapseGap > 0 && row.gapSide) {
    const safeGap = Math.min(row.collapseGap, Math.max(0, nextGapOffset));
    if (safeGap !== row.lastGapOffset) {
      const marginPx = Math.round(-(row.collapseGap - safeGap));
      if (row.gapSide === "top") {
        row.root.style.marginTop = marginPx ? `${marginPx}px` : "";
        row.root.style.marginBottom = "";
      } else {
        row.root.style.marginBottom = marginPx ? `${marginPx}px` : "";
        row.root.style.marginTop = "";
      }
      row.lastGapOffset = safeGap;
    }
  }
}

function applyRowAt(
  row: ActiveTransitionRow,
  eased: number,
  totalDelta?: number,
  anchorBottom = false,
  step = scrollPixelStep(),
) {
  if (row.skipHeaderCollapse || row.snapCollapsed) {
    writeRowHeights(row, row.headerHeight, 0, 0);
    return;
  }

  const headerTarget = row.collapsing ? row.headerHeight : 0;
  const bodyStart = row.keepBodyOpen ? row.bodyHeight : row.startBodyHeight;
  const bodyTarget = row.keepBodyOpen ? row.bodyHeight : (row.collapsing ? 0 : row.bodyHeight);
  const gapTarget = row.collapsing ? 0 : row.collapseGap;
  if (eased <= 0) {
    writeRowHeights(row, row.startHeaderHeight, bodyStart, row.startGapOffset);
    return;
  }
  if (eased >= 1) {
    writeRowHeights(row, headerTarget, bodyTarget, gapTarget, row.liveTargetDurationMs === 0);
    return;
  }

  const rowTotalDelta = (headerTarget + bodyTarget + gapTarget) - (row.startHeaderHeight + bodyStart + row.startGapOffset);
  const appliedDelta = totalDelta ?? quantizeTransitionStep(rowTotalDelta, eased, step, row.collapsing);

  if (!row.headerTrack) {
    const targetTotal = Math.max(0, row.startBodyHeight + row.startGapOffset + appliedDelta);
    if (row.collapseGap > 0) {
      if (!row.collapsing && anchorBottom) {
        const prevB = row.lastBodyHeight >= 0 ? row.lastBodyHeight : row.startBodyHeight;
        const prevG = row.lastGapOffset >= 0 ? row.lastGapOffset : row.startGapOffset;
        const bHi = Math.min(row.bodyHeight, targetTotal - prevG);
        const bLo = Math.min(bHi, Math.max(prevB, targetTotal - row.collapseGap));
        const remExact = Math.max(0, (row.bodyHeight - row.startBodyHeight) * (1 - eased));
        const remSteps = Math.round(remExact / step);
        const kMin = Math.ceil((row.bodyHeight - bHi - 1e-6) / step);
        const kMax = Math.floor((row.bodyHeight - bLo + 1e-6) / step);
        const nextBody = kMin <= kMax
          ? row.bodyHeight - Math.min(kMax, Math.max(kMin, remSteps)) * step
          : Math.min(bHi, Math.max(bLo, Math.round(row.bodyHeight - remExact)));
        writeRowHeights(row, 0, nextBody, targetTotal - nextBody);
      } else {
        const nextGap = Math.min(row.collapseGap, Math.max(0, Math.round(row.startGapOffset + (gapTarget - row.startGapOffset) * eased)));
        const clampedGap = Math.min(nextGap, targetTotal);
        const nextBody = Math.min(row.bodyHeight, Math.max(0, targetTotal - clampedGap));
        writeRowHeights(row, 0, nextBody, targetTotal - nextBody);
      }
    } else {
      writeRowHeights(row, 0, targetTotal, 0);
    }
    return;
  }
  if (row.keepBodyOpen) {
    writeRowHeights(row, row.startHeaderHeight + appliedDelta, row.bodyHeight, row.collapseGap);
    return;
  }

  // Keep headerHeight + bodyHeight === targetTotal while keeping both tracks
  // monotonic, non-negative, and aligned to the card interior's device-pixel
  // phase so icons, borders, and text inside cards never shift mid-transition.
  const prevH = row.lastHeaderHeight >= 0 ? row.lastHeaderHeight : row.startHeaderHeight;
  const prevB = row.lastBodyHeight >= 0 ? row.lastBodyHeight : row.startBodyHeight;
  const targetTotal = Math.max(0, row.startHeaderHeight + row.startBodyHeight + appliedDelta);
  let nextH: number;
  let nextB: number;

  if (!row.collapsing) {
    if (anchorBottom) {
      const bHi = Math.min(bodyTarget, targetTotal - headerTarget);
      const bLo = Math.min(bHi, Math.max(prevB, targetTotal - prevH));
      const remExact = Math.max(0, (bodyTarget - row.startBodyHeight) * (1 - eased));
      const remSteps = Math.round(remExact / step);
      const kMin = Math.ceil((bodyTarget - bHi - 1e-6) / step);
      const kMax = Math.floor((bodyTarget - bLo + 1e-6) / step);
      if (kMin <= kMax) {
        const k = Math.min(kMax, Math.max(kMin, remSteps));
        nextB = bodyTarget - k * step;
      } else {
        nextB = Math.min(bHi, Math.max(bLo, Math.round(bodyTarget - remExact)));
      }
      nextH = targetTotal - nextB;
    } else {
      const hHi = Math.max(headerTarget, Math.min(prevH, targetTotal - prevB));
      const hLo = Math.min(hHi, Math.max(headerTarget, targetTotal - bodyTarget));
      const hExact = row.startHeaderHeight + (headerTarget - row.startHeaderHeight) * eased;
      const hSteps = Math.round((hExact - headerTarget) / step);
      const kMin = Math.ceil((hLo - headerTarget - 1e-6) / step);
      const kMax = Math.floor((hHi - headerTarget + 1e-6) / step);
      if (kMin <= kMax) {
        const k = Math.min(kMax, Math.max(kMin, hSteps));
        nextH = headerTarget + k * step;
      } else {
        nextH = Math.min(hHi, Math.max(hLo, Math.round(hExact)));
      }
      nextB = targetTotal - nextH;
    }
  } else {
    if (anchorBottom) {
      const bHi = Math.max(bodyTarget, Math.min(prevB, targetTotal - prevH));
      const bLo = Math.min(bHi, Math.max(bodyTarget, targetTotal - headerTarget));
      const shrinkExact = Math.max(0, (row.startBodyHeight - bodyTarget) * eased);
      const shrinkSteps = Math.round(shrinkExact / step);
      const kMin = Math.ceil((row.startBodyHeight - bHi - 1e-6) / step);
      const kMax = Math.floor((row.startBodyHeight - bLo + 1e-6) / step);
      if (kMin <= kMax) {
        const k = Math.min(kMax, Math.max(kMin, shrinkSteps));
        nextB = row.startBodyHeight - k * step;
      } else {
        nextB = Math.min(bHi, Math.max(bLo, Math.round(row.startBodyHeight - shrinkExact)));
      }
      nextH = targetTotal - nextB;
    } else {
      const hHi = Math.min(headerTarget, targetTotal - bodyTarget);
      const hLo = Math.min(hHi, Math.max(prevH, targetTotal - prevB));
      const growExact = Math.max(0, (headerTarget - row.startHeaderHeight) * eased);
      const growSteps = Math.round(growExact / step);
      const kMin = Math.ceil((hLo - row.startHeaderHeight - 1e-6) / step);
      const kMax = Math.floor((hHi - row.startHeaderHeight + 1e-6) / step);
      if (kMin <= kMax) {
        const k = Math.min(kMax, Math.max(kMin, growSteps));
        nextH = row.startHeaderHeight + k * step;
      } else {
        nextH = Math.min(hHi, Math.max(hLo, Math.round(row.startHeaderHeight + growExact)));
      }
      nextB = targetTotal - nextH;
    }
  }

  writeRowHeights(row, nextH, nextB);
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
    if (row.collapseGap > 0) {
      from += row.startGapOffset - row.lastGapOffset;
      to += (row.collapsing ? 0 : row.collapseGap) - row.lastGapOffset;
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
    if (anchor.trigger) scroller.scrollTop += Math.round(anchor.trigger.getBoundingClientRect().top - anchor.targetTop);
    anchor.startScroll = scroller.scrollTop;
    anchor.targetScroll = anchor.startScroll;
    const range = projectScrollRange(scroller.scrollHeight - viewport - anchor.tailRoom);
    anchor.startBias = anchor.startScroll - Math.max(0, range.from + anchor.carriedRoom);
  } else {
    anchor.targetScroll = null;
    scroller.style.removeProperty(TAIL_ROOM);
  }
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
        anchor.targetScroll = null;
        scroller.style.removeProperty(TAIL_ROOM);
      }
      const previousTop = scroller.scrollTop;
      scroller.scrollTop = scroller.scrollHeight;
      if (emitEvent && scroller.scrollTop !== previousTop) scroller.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
      return;
    }
    if (anchor.targetScroll !== null) {
      const target = Math.max(0, anchor.targetScroll);
      if (Math.abs(scroller.scrollTop - target) >= 0.5) {
        scroller.scrollTop = target;
        if (emitEvent) scroller.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
      }
      return;
    }
    // Fallback before the first tick runs.
    const overflow = scroller.scrollHeight - scroller.clientHeight;
    const step = scrollPixelStep();
    const delta = interpolatedScrollTop(anchor, overflow, lastAppliedEased) - anchor.startScroll;
    const target = Math.max(0, anchor.startScroll + Math.trunc(delta / step) * step);
    if (Math.abs(scroller.scrollTop - target) >= 0.5) {
      scroller.scrollTop = target;
      if (emitEvent) scroller.dispatchEvent(new Event(TRANSCRIPT_SCROLL_ADJUSTED_EVENT));
    }
    return;
  }
  if (trigger && trigger.isConnected) {
    const delta = trigger.getBoundingClientRect().top - targetTop;
    if (Math.abs(delta) > 0.5) {
      scroller.scrollTop += Math.round(delta);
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
  // Measure the actual content bottom (excluding `--cards-transition-tail-room`
  // and excluding empty viewport space below short conversations) so phantom
  // whitespace never steals animation budget from visible summary rows.
  const scrollStream = scroller?.firstElementChild as HTMLElement | null;
  const scrollPadBottom = scroller ? (parseFloat(getComputedStyle(scroller).paddingBottom) || 0) : 0;
  const scrollContentBottom = scroller
    ? (scrollStream
      ? scrollStream.getBoundingClientRect().bottom + scrollPadBottom
      : viewTop - scroller.scrollTop + scroller.scrollHeight - (anchor?.tailRoom ?? 0))
    : 0;
  const triggerEl = anchor?.trigger?.isConnected ? anchor.trigger : null;
  const triggerTopNow = triggerEl ? triggerEl.getBoundingClientRect().top : viewBottom;
  // Use the pre-mutation anchor screen position (not the live trigger rect,
  // which newly mounted expanded cards can temporarily push below the viewport).
  const anchorScreenY = anchor && scroller
    ? (anchor.pinToBottom
      ? viewBottom
      : (triggerEl
        ? Math.min(viewBottom, Math.max(viewTop, anchor.targetTop))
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
      const isAbove = anchor.pinToBottom
        || (triggerEl
          ? Boolean(item.entry.bodyTrack.compareDocumentPosition(triggerEl) & Node.DOCUMENT_POSITION_FOLLOWING)
          : item.rowBottom <= anchorScreenY + 2);
      if (isAbove) {
        aboveAnchor.push(item);
      } else {
        belowAnchor.push(item);
      }
    }

    if (aboveAnchor.length > 0) {
      const last = aboveAnchor[aboveAnchor.length - 1];
      const fixedBelowLast = anchor.pinToBottom
        ? Math.max(0, scrollContentBottom - last.rowBottom)
        : Math.max(0, triggerTopNow - last.rowBottom);
      const availableAbove = anchor.pinToBottom ? viewHeight : Math.max(0, anchorScreenY - viewTop);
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
      const fixedAboveFirst = Math.max(0, first.rowTop - triggerTopNow);
      let budget = Math.max(0, (viewBottom - anchorScreenY) - fixedAboveFirst) + VIEWPORT_BUDGET_MARGIN_PX;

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
    // For a trailing summary row above `.workspace-details`, absorb the CSS
    // `-4px` collapsed footer pull into the summary's own header track instead
    // of animating `.workspace-details`'s marginTop. Mutating the footer's top
    // margin shifts every bottom-pinned card upward in discrete quantization
    // steps (producing a visible secondary upward jump when `nextG` snaps to 0
    // on the final frame); keeping `.workspace-details` at its settled margin
    // throughout lets bottom-aligned cards stay completely stationary and lets
    // expanding cards land in one smooth motion.
    const trailingDetailsGap = item.entry.headerTrack && !item.entry.keepBodyOpen
      ? resolveTrailingDetailsGap(item.entry.root)
      : 0;
    const effectiveHeaderHeight = Math.max(0, item.headerHeight - trailingDetailsGap);
    const { target: gapTargetEl, gap: collapseGap, side: gapSide } = item.entry.collapseGap && !item.entry.headerTrack
      ? resolveRowCollapseGap(item.entry.root)
      : { target: undefined, gap: 0, side: null };
    const existingGapMargin = gapTargetEl && gapSide
      ? parseFloat(gapSide === "top" ? gapTargetEl.style.marginTop : gapTargetEl.style.marginBottom)
      : NaN;
    const startGapOffset = collapseGap > 0
      ? (Number.isFinite(existingGapMargin)
        ? Math.min(collapseGap, Math.max(0, collapseGap + existingGapMargin))
        : (item.entry.collapsing ? collapseGap : 0))
      : 0;
    const active: ActiveTransitionRow = {
      root: gapTargetEl ?? item.entry.root,
      headerTrack: item.entry.headerTrack,
      headerInner: item.entry.headerInner,
      bodyClip: item.entry.bodyClip,
      bodyTrack: item.entry.bodyTrack,
      bodyInner: item.entry.bodyInner,
      headerHeight: effectiveHeaderHeight,
      trailingDetailsGap,
      bodyHeight,
      liveTargetBodyHeight: bodyHeight,
      liveTargetStartHeight: bodyHeight,
      liveTargetStartedAt: 0,
      liveTargetDurationMs: 0,
      fullBodyHeight: item.fullBodyHeight,
      maxBodyHeight: item.maxBodyHeight,
      bottomAlign: item.bottomAlign,
      skipHeaderCollapse: item.skipHeaderCollapse,
      snapCollapsed: item.snapCollapsed,
      collapsing: item.entry.collapsing,
      keepBodyOpen: item.entry.keepBodyOpen,
      collapseGap,
      gapSide,
      lastHeaderHeight: -1,
      lastBodyHeight: -1,
      lastGapOffset: -1,
      // A second click can reverse a global toggle before it settles. The
      // retained tracks still carry the presentation of the previous frame;
      // continue from it instead of snapping to the opposite endpoint.
      startHeaderHeight: parseFloat(item.entry.headerTrack?.style.height ?? "") || 0,
      startBodyHeight: parseFloat(item.entry.bodyTrack.style.height) || 0,
      startGapOffset,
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
      active.startBodyHeight = active.bodyHeight;
      active.lastBodyHeight = active.bodyHeight;
      active.bodyTrack.style.height = "";
      active.bodyTrack.style.visibility = "";
      if (active.bodyClip) {
        active.bodyClip.style.overflow = "";
        active.bodyClip.style.visibility = "";
        active.bodyClip.style.opacity = "";
        active.bodyClip.style.padding = "";
        active.bodyClip.style.margin = "";
      }
    }
    applyRowAt(active, initialEased);
    item.entry.active = active;
    previousTransitionRows.set(active.bodyTrack, active);
    activeTransitionRows.add(active);
  }

  if (transitionStartedAt === 0) {
    let totalAnimatedPx = 0;
    let allCollapsing = true;
    for (const row of activeTransitionRows) {
      if (!row.collapsing) allCollapsing = false;
      if (!row.keepBodyOpen && !row.skipHeaderCollapse && !row.snapCollapsed) {
        totalAnimatedPx += row.collapsing ? row.startBodyHeight : row.bodyHeight;
      }
    }
    transitionDurationMs = resolveCardsTransitionDuration(totalAnimatedPx, allCollapsing);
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
export const LIVE_EXPAND_PREFETCH_WAIT_MS = 240;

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

export function isAboveActiveCardsTransitionTrigger(element: HTMLElement): boolean {
  const trigger = activeTransitionAnchor?.trigger;
  if (!activeTransitionAnchor || activeTransitionAnchor.pinToBottom || !trigger?.isConnected) return true;
  return Boolean(element.compareDocumentPosition(trigger) & Node.DOCUMENT_POSITION_FOLLOWING);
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
    const syncLiveScroll = () => {
      // While `tailRoom > 0` the animation clock interpolates scrollTop on
      // its own schedule, so a second writer would alternate between two
      // scrollHeight snapshots. Once already overflowing (`!tailRoom`), pin
      // synchronously before paint so streaming text below an expanding
      // summary never drops the footer for a frame and snaps cards upward.
      if (!activeTransitionAnchor?.pinToBottom || (!awaitingFirstPaint && !activeTransitionAnchor.tailRoom)) {
        syncTransitionAnchorScroll(true);
      }
    };
    const observer = typeof ResizeObserver === "function"
      ? new ResizeObserver(syncLiveScroll)
      : null;
    if (observer) {
      observer.observe(scroller);
      if (scroller.firstElementChild) observer.observe(scroller.firstElementChild);
    }
    scroller.addEventListener(TRANSCRIPT_FINAL_OUTPUT_EVENT, syncLiveScroll);
    scroller.addEventListener(TRANSCRIPT_CONTENT_GROWTH_EVENT, syncLiveScroll);
    activeTransitionAnchor = {
      scroller,
      trigger,
      pinToBottom,
      targetTop,
      carriedRoom,
      tailRoom: carriedRoom,
      startScroll: scroller.scrollTop,
      startBias: 0,
      targetScroll: null,
      cleanup: () => {
        scroller.style.removeProperty(TAIL_ROOM);
        observer?.disconnect();
        scroller.removeEventListener(TRANSCRIPT_FINAL_OUTPUT_EVENT, syncLiveScroll);
        scroller.removeEventListener(TRANSCRIPT_CONTENT_GROWTH_EVENT, syncLiveScroll);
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
  // Ease mid-expand height growth over a short ramp instead of applying
  // `delta * eased` in a single frame (which produces a secondary upward shift
  // of expanding cards during live streaming).
  // Keep collapsing body heights fixed so shrinking cards never bounce larger.
  let anyLiveTargetPending = false;
  const maxLiveEndAt = transitionStartedAt + transitionDurationMs + LIVE_GROWTH_MAX_EXTEND_MS;
  const step = scrollPixelStep();
  for (const row of activeTransitionRows) {
    if (row.skipHeaderCollapse || row.snapCollapsed) continue;
    if (!row.collapsing && !row.keepBodyOpen) {
      const liveBodyH = row.bodyInner.getBoundingClientRect().height;
      const boundedBodyH = row.bottomAlign ? clippedBodyHeight(liveBodyH, row.maxBodyHeight) : Math.min(liveBodyH, row.maxBodyHeight);
      if (boundedBodyH > 0) {
        row.fullBodyHeight = liveBodyH;
        if (row.liveTargetDurationMs > 0) {
          const lt = Math.min(1, Math.max(0, now - row.liveTargetStartedAt) / row.liveTargetDurationMs);
          if (lt >= 1 || now >= maxLiveEndAt) {
            row.bodyHeight = row.liveTargetBodyHeight;
            row.liveTargetStartHeight = row.liveTargetBodyHeight;
            row.liveTargetStartedAt = 0;
            row.liveTargetDurationMs = 0;
          } else {
            const le = easeCardsTransition(lt, 0.35);
            const rawH = row.liveTargetStartHeight + (row.liveTargetBodyHeight - row.liveTargetStartHeight) * le;
            const rem = row.liveTargetBodyHeight - rawH;
            row.bodyHeight = Math.max(0, row.liveTargetBodyHeight - Math.round(rem / step) * step);
          }
        }
        if (Math.abs(boundedBodyH - row.liveTargetBodyHeight) >= 0.5) {
          const growthAbs = Math.abs(boundedBodyH - row.bodyHeight);
          const remainingCap = Math.max(0, maxLiveEndAt - now);
          const desiredDuration = Math.min(
            LIVE_GROWTH_MAX_DURATION_MS,
            Math.max(LIVE_GROWTH_MIN_DURATION_MS, Math.round(growthAbs * 2.5)),
          );
          const rampDuration = Math.min(desiredDuration, remainingCap);
          row.liveTargetBodyHeight = boundedBodyH;
          if (growthAbs > step && rampDuration > 16 && row.lastBodyHeight >= 0 && progress > 0) {
            row.liveTargetStartHeight = row.bodyHeight;
            row.liveTargetStartedAt = now;
            row.liveTargetDurationMs = rampDuration;
          } else {
            row.bodyHeight = boundedBodyH;
            row.liveTargetStartHeight = boundedBodyH;
            row.liveTargetStartedAt = 0;
            row.liveTargetDurationMs = 0;
          }
        }
        if (row.liveTargetDurationMs > 0) {
          anyLiveTargetPending = true;
        }
      }
    } else if (row.collapsing && row.headerInner) {
      const liveHeaderH = Math.max(0, row.headerInner.getBoundingClientRect().height - row.trailingDetailsGap);
      if (liveHeaderH > 0) row.headerHeight = liveHeaderH;
    }
  }

  const rows = [...activeTransitionRows].sort((a, b) =>
    a.bodyTrack.compareDocumentPosition(b.bodyTrack) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1);
  const anchor = activeTransitionAnchor;
  if (anchor && !anchor.pinToBottom && anchor.trigger?.isConnected) {
    // Anchor outward from the clicked trigger: rows above keep their bottom
    // edge phase-locked to the trigger, rows below keep their top edge locked.
    const trigger = anchor.trigger;
    for (const row of rows) {
      const isAbove = Boolean(row.bodyTrack.compareDocumentPosition(trigger) & Node.DOCUMENT_POSITION_FOLLOWING);
      applyRowAt(row, eased, undefined, isAbove, step);
    }
  } else if (anchor?.pinToBottom && anchor.tailRoom > 0 && eased < 1) {
    // Crossing the overflow threshold splits total height travel into a
    // top-scroll portion (above the pivot) and a bottom-shift portion (below
    // the pivot). Quantizing each portion independently keeps scrollTop, every
    // card track, and every reply between rows strictly monotonic without
    // overshoot or reversal.
    const overflow = anchor.scroller.scrollHeight - anchor.scroller.clientHeight;
    const { to } = projectScrollRange(overflow - anchor.tailRoom);
    const endScroll = Math.max(0, to);
    const scrollDeltaTotal = endScroll - anchor.startScroll;
    const deltas = rows.map(row => {
      if (row.skipHeaderCollapse || row.snapCollapsed) return 0;
      const headerTarget = row.collapsing ? row.headerHeight : 0;
      const bodyStart = row.keepBodyOpen ? row.bodyHeight : row.startBodyHeight;
      const bodyTarget = row.keepBodyOpen ? row.bodyHeight : (row.collapsing ? 0 : row.bodyHeight);
      const gapTarget = row.collapsing ? 0 : row.collapseGap;
      return (headerTarget + bodyTarget + gapTarget) - (row.startHeaderHeight + bodyStart + row.startGapOffset);
    });
    const totalG = deltas.reduce((sum, d) => sum + d, 0);
    const dir = Math.sign(totalG);
    const pivotScroll = dir !== 0
      ? dir * Math.min(Math.abs(totalG), Math.max(0, scrollDeltaTotal * dir))
      : 0;
    let acc = 0;
    let scrollAccum = 0;
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      const d = deltas[i];
      if (row.skipHeaderCollapse || row.snapCollapsed) {
        applyRowAt(row, eased, 0, true, step);
        continue;
      }
      if (dir !== 0 && Math.sign(d) === dir) {
        const startAbs = Math.abs(acc);
        const endAbs = Math.abs(acc + d);
        const pivotAbs = Math.abs(pivotScroll);
        if (endAbs <= pivotAbs) {
          const q = quantizeTransitionStep(d, eased, step, row.collapsing);
          applyRowAt(row, eased, q, true, step);
          scrollAccum += q;
        } else if (startAbs >= pivotAbs) {
          const q = quantizeTransitionStep(d, eased, step, row.collapsing);
          applyRowAt(row, eased, q, false, step);
        } else {
          const wScroll = pivotScroll - acc;
          const wBottom = (acc + d) - pivotScroll;
          const qScroll = quantizeTransitionStep(wScroll, eased, step, row.collapsing);
          const qBottom = quantizeTransitionStep(wBottom, eased, step, row.collapsing);
          applyRowAt(row, eased, qScroll + qBottom, Math.abs(wScroll) >= Math.abs(wBottom), step);
          scrollAccum += qScroll;
        }
        acc += d;
      } else {
        const q = quantizeTransitionStep(d, eased, step, row.collapsing);
        applyRowAt(row, eased, q, Math.abs(acc) < Math.abs(pivotScroll), step);
      }
    }
    const extraScroll = scrollDeltaTotal - pivotScroll;
    scrollAccum += quantizeTransitionStep(extraScroll, eased, step, rows.every(row => row.collapsing));
    anchor.targetScroll = anchor.startScroll + scrollAccum;
  } else {
    if (anchor) anchor.targetScroll = null;
    const overflows = Boolean(anchor?.pinToBottom && (anchor.scroller.scrollHeight > anchor.scroller.clientHeight || anchor.tailRoom > 0));
    for (const row of rows) {
      applyRowAt(row, eased, undefined, overflows || row.bottomAlign, step);
    }
  }
  syncTransitionAnchorScroll(false);

  if ((progress < 1 || anyLiveTargetPending) && activeTransitionRows.size > 0) {
    transitionRafId = requestAnimationFrame(tickCardsTransition);
  } else if (progress >= 1 && !anyLiveTargetPending && transitionOnComplete) {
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
  const rootRef = useRef<HTMLDivElement>(null);
  const clipRef = useRef<HTMLDivElement>(null);
  const trackRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  const transitioning = transitionPhase !== "idle";
  useLayoutEffect(() => {
    const root = rootRef.current;
    const bodyClip = clipRef.current;
    const bodyTrack = trackRef.current;
    const bodyInner = innerRef.current;
    if (!transitioning || !root || !bodyClip || !bodyTrack || !bodyInner) return;
    const gapTargetEl = noticeGapTarget(root);
    const unregister = registerCardsTransitionRow({
      root, bodyClip, bodyTrack, bodyInner, collapsing: transitionPhase === "collapsing", keepBodyOpen: false, collapseGap: true, active: null,
    });
    return () => {
      unregister();
      gapTargetEl.style.marginTop = "";
      gapTargetEl.style.marginBottom = "";
      root.style.marginTop = "";
      root.style.marginBottom = "";
      bodyClip.style.overflow = "";
      bodyClip.style.visibility = "";
      bodyClip.style.opacity = "";
      bodyClip.style.padding = "";
      bodyClip.style.margin = "";
      bodyTrack.style.height = "";
      bodyTrack.style.visibility = "";
      bodyTrack.style.display = "";
      bodyTrack.style.flexDirection = "";
      bodyTrack.style.justifyContent = "";
    };
  }, [transitionPhase, transitioning]);
  return <div
    ref={rootRef}
    inert={transitioning}
    style={{ display: "flex", flexDirection: "column", width: "100%", minWidth: 0 }}
  >
    <div
      ref={clipRef}
      style={transitioning ? { width: "100%", minWidth: 0, boxSizing: "content-box", overflow: "clip", pointerEvents: "none" } : { width: "100%", minWidth: 0 }}
    >
      <div ref={trackRef} style={{ width: "100%", minWidth: 0 }}>
        <div ref={innerRef} style={{ flexShrink: 0 }}>
          <TranscriptNoticeCard {...props} animateAppear={transitioning ? false : props.animateAppear} />
        </div>
      </div>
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
  const bodyClipRef = useRef<HTMLDivElement>(null);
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
    const bodyClip = bodyClipRef.current;
    const bodyTrack = bodyTrackRef.current;
    const bodyInner = bodyInnerRef.current;
    if (!isGlobalTransition) {
      if (headerTrack) {
        headerTrack.style.height = "";
      }
      if (bodyClip) {
        bodyClip.style.overflow = "";
        bodyClip.style.visibility = "";
        bodyClip.style.opacity = "";
        bodyClip.style.padding = "";
        bodyClip.style.margin = "";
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
    if (!headerTrack || !headerInner || !bodyClip || !bodyTrack || !bodyInner) return;

    return registerCardsTransitionRow({
      root: rowRef.current ?? undefined,
      headerTrack,
      headerInner,
      bodyClip,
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
        ref={bodyClipRef}
        className={isGlobalTransition ? "activity-summary-body-clip" : undefined}
        style={isGlobalTransition && !keepBodyExpanded
          // Clip the already-laid-out cards without promoting a separate opacity
          // layer (which shifts glyphs at fractional DPI) and extend the clip
          // box via padding + negative margin so card shadows paint cleanly in
          // both Chromium and Safari/WKWebView without `overflow-clip-margin`.
          ? { width: "100%", minWidth: 0, boxSizing: "content-box", overflow: "clip", pointerEvents: "none" }
          : { width: "100%", minWidth: 0 }}
      >
        <div
          ref={bodyTrackRef}
          className={isGlobalTransition ? "activity-summary-body-track" : undefined}
          style={{ width: "100%", minWidth: 0 }}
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
    </div>
  );
});

ActivitySummaryRow.displayName = "ActivitySummaryRow";
export default ActivitySummaryRow;

import { quantizeTransitionStep, scrollPixelStep } from "../../services/pixelQuantization";

export type CardsTransitionPhase = "idle" | "collapsing" | "expanding";

// Keep the footer toggle brief so the last few clipped pixels don't linger.
export const CARDS_TRANSITION_DURATION_MS = 200;
export const CARDS_TRANSITION_MAX_DURATION_MS = 250;
const CARDS_COLLAPSE_MIN_DURATION_MS = 130;
const CARDS_COLLAPSE_RAMP_START_PX = 48;
export const LIVE_GROWTH_MIN_DURATION_MS = 80;
export const LIVE_GROWTH_MAX_DURATION_MS = 180;
export const LIVE_GROWTH_MAX_EXTEND_MS = 160;
export const VIEWPORT_BUDGET_MARGIN_PX = 28;
// A conservative lower bound for a full header plus the list gap. Keep enough
// cards to cover the entire clipped track even when all their bodies are folded.
export const MIN_TRANSITION_CARD_STRIDE_PX = 24;

export function resolveCardsTransitionDuration(totalAnimatedPx: number, collapsing = false): number {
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
export function easeCardsTransition(t: number, softness = 0): number {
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

export type PendingTransitionRow = {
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

export type ActiveTransitionRow = {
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


export type CardsTransitionAnchor = {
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
export const TAIL_ROOM = "--cards-transition-tail-room";
// Cross-browser shadow headroom (covers both `--card-shadow` and 14px active
// card glow) applied via padding + negative margin on `bodyClip` instead of
// `overflow-clip-margin`, which Safari/WKWebView ignores.
export const SHADOW_CLIP_PAD_PX = 16;
export const COLLAPSE_SLIT_FADE_PX = 16;
export const TRAILING_SUMMARY_DETAILS_GAP_PX = 4;

export function noticeGapTarget(root: HTMLElement): HTMLElement {
  return root.parentElement?.hasAttribute("data-transcript-id") ? root.parentElement : root;
}

export function resolveTrailingDetailsGap(root?: HTMLElement): number {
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

export function resolveRowCollapseGap(root?: HTMLElement): { target?: HTMLElement; gap: number; side: "top" | "bottom" | null } {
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

export function syncBodyClip(row: ActiveTransitionRow, headerHeight: number, bodyHeight: number) {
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

export function writeRowHeights(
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

export function getRowTotalDelta(row: ActiveTransitionRow): number {
  if (row.skipHeaderCollapse || row.snapCollapsed) return 0;
  const headerTarget = row.collapsing ? row.headerHeight : 0;
  const bodyStart = row.keepBodyOpen ? row.bodyHeight : row.startBodyHeight;
  const bodyTarget = row.keepBodyOpen ? row.bodyHeight : (row.collapsing ? 0 : row.bodyHeight);
  const gapTarget = row.collapsing ? 0 : row.collapseGap;
  return (headerTarget + bodyTarget + gapTarget) - (row.startHeaderHeight + bodyStart + row.startGapOffset);
}

export function applyRowAt(
  row: ActiveTransitionRow,
  eased: number,
  totalDelta?: number,
  anchorBottom = false,
  step = scrollPixelStep(),
  topShift?: { current: number; target: number },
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
  const canRelease = !row.collapsing && row.liveTargetDurationMs === 0;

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
      // When earlier rows or scroll shift this row's top downward while its
      // own summary header shrinks upward, pick `nextH` so their sum
      // (`topShift.current + nextH - startHeaderHeight`) moves monotonically
      // along the net card travel instead of zig-zagging on alternating frames.
      const hExact = topShift && !row.bottomAlign
        ? row.startHeaderHeight + quantizeTransitionStep(topShift.target + (headerTarget - row.startHeaderHeight), eased, step, false) - topShift.current
        : row.startHeaderHeight + (headerTarget - row.startHeaderHeight) * eased;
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
      const growExact = topShift && !row.bottomAlign
        ? quantizeTransitionStep(topShift.target + (headerTarget - row.startHeaderHeight), eased, step, true) - topShift.current
        : Math.max(0, (headerTarget - row.startHeaderHeight) * eased);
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

  writeRowHeights(row, nextH, nextB, row.collapseGap, canRelease);
}

export function clippedBodyHeight(fullHeight: number, limit: number) {
  if (fullHeight <= limit) return fullHeight;
  const step = scrollPixelStep();
  return Math.max(0, fullHeight - Math.ceil((fullHeight - limit) / step) * step);
}


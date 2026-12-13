import { t } from "../../../i18n";
import React, { useRef, useEffect, useLayoutEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { useReducedMotion } from "motion/react";
import { isTranscriptPinned, notifyTranscriptContentGrowth } from "../../../services/transcriptScroll";
import { quantizeTransitionStep, scrollPixelStep } from "../../../services/pixelQuantization";
import { AnimatedDisclosure } from "../../AnimatedDisclosure";

const WORKING_INDICATOR_HEIGHT = 24;
const WORKING_INDICATOR_MARGIN_BOTTOM = 6;
const WORKING_INDICATOR_TOTAL_HEIGHT = WORKING_INDICATOR_HEIGHT + WORKING_INDICATOR_MARGIN_BOTTOM;
const WORKING_INDICATOR_DURATION_MS = 200;

function easeOutCubic(t: number): number {
  const inv = 1 - t;
  return 1 - inv * inv * inv;
}

/** Clip the outer container to a device-pixel-quantized height while keeping
 * the inner indicator fixed-height and anchored to the stationary edge,
 * so text never drifts across a two-stage height/margin inflection and the
 * outer layout box never toggles a compositor layer on animation end. */
function applyWorkingIndicatorFrame(
  element: HTMLDivElement,
  inner: HTMLDivElement | null,
  totalHeight: number,
  progress: number,
) {
  element.style.height = `${totalHeight}px`;
  element.style.overflow = "hidden";
  if (inner) {
    inner.style.opacity = String(progress);
    inner.style.transform = progress < 1 ? `translateX(${(-4 * (1 - progress)).toFixed(2)}px)` : "";
  }
}

function clearWorkingIndicatorStyles(element: HTMLDivElement, inner: HTMLDivElement | null) {
  element.style.height = "";
  element.style.overflow = "";
  element.style.justifyContent = "";
  if (inner) {
    inner.style.opacity = "";
    inner.style.transform = "";
  }
}

interface WorkspaceDetailsPanelProps {
  /** Controlled by the workbench so at most one footer disclosure is expanded. */
  open: boolean;
  onToggle: () => void;
  showWorking?: boolean;
  /** Reserve the full row on follow-up send and release it when the turn ends. */
  workingInPlace?: boolean;
  /** Keep an existing row until its replacement reply has been laid out. */
  holdWorkingForReply?: boolean;
  compacting?: boolean;
  /** Overrides the generic Working label for a known lifecycle phase. */
  workingLabel?: string;
  /** Defaults to the node wording; Planner turns may use different workspaces. */
  label?: string;
  summaryAction?: React.ReactNode;
  children: React.ReactNode;
  scrollContainerRef?: React.RefObject<HTMLDivElement | null>;
  onBeforeToggle?: () => void;
  onAfterToggle?: () => void;
}

export const WorkspaceDetailsPanel: React.FC<WorkspaceDetailsPanelProps> = ({
  open,
  onToggle,
  showWorking = false,
  workingInPlace = false,
  holdWorkingForReply = false,
  compacting,
  workingLabel,
  label,
  summaryAction,
  children,
  scrollContainerRef,
  onBeforeToggle,
  onAfterToggle,
}) => {
  const panelRef = useRef<HTMLDivElement>(null);
  const workingRef = useRef<HTMLDivElement>(null);
  const workingInnerRef = useRef<HTMLDivElement>(null);
  const workingRafRef = useRef<number | null>(null);
  const reduceMotion = useReducedMotion();
  const [renderedWorking, setRenderedWorking] = useState(showWorking);
  const holdingWorking = !showWorking && holdWorkingForReply && renderedWorking;
  const working = showWorking || holdingWorking;
  const prevWorkingRef = useRef(working);
  const workingProgressRef = useRef(working ? 1 : 0);
  const workingTotalRef = useRef(working ? WORKING_INDICATOR_TOTAL_HEIGHT : 0);

  const workingText = compacting ? "Compacting…" : (workingLabel ?? "Working…");
  const lastWorkingTextRef = useRef(workingText);
  if (working) lastWorkingTextRef.current = workingText;
  const displayedWorkingText = working ? workingText : lastWorkingTextRef.current;
  const workingBaseText = displayedWorkingText.endsWith("…")
    ? displayedWorkingText.slice(0, -1)
    : displayedWorkingText.endsWith("...")
      ? displayedWorkingText.slice(0, -3)
      : null;

  if (working && !renderedWorking) setRenderedWorking(true);

  // A final reply can replace the waiting row in the same paint. Measure the
  // last laid-out position in the column, independent of viewport scrolling.
  const waitingTopRef = useRef<number | null>(null);
  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!working || reduceMotion || !panel?.parentElement) return;
    waitingTopRef.current = null;
    const observer = new ResizeObserver(() => { waitingTopRef.current = panel.offsetTop; });
    observer.observe(panel.parentElement);
    return () => observer.disconnect();
  }, [working, reduceMotion]);

  useEffect(() => () => {
    if (workingRafRef.current !== null) {
      cancelAnimationFrame(workingRafRef.current);
      workingRafRef.current = null;
    }
  }, []);

  useLayoutEffect(() => {
    if (!reduceMotion && working === prevWorkingRef.current) return;
    if (workingRafRef.current !== null) {
      cancelAnimationFrame(workingRafRef.current);
      workingRafRef.current = null;
    }
    prevWorkingRef.current = working;

    const element = workingRef.current;
    const targetProgress = working ? 1 : 0;
    const targetTotal = working ? WORKING_INDICATOR_TOTAL_HEIGHT : 0;
    if (reduceMotion || !element) {
      workingProgressRef.current = targetProgress;
      workingTotalRef.current = targetTotal;
      if (element) clearWorkingIndicatorStyles(element, workingInnerRef.current);
      if (!working) setRenderedWorking(false);
      return;
    }

    const inPlaceReveal = working && workingInPlace;
    // Only animate space the reply didn't already take. Otherwise the footer
    // overshoots, or a bottom-pinned transcript pulls the reply back down.
    const panel = panelRef.current;
    const growth = !working && panel && waitingTopRef.current !== null
      ? Math.max(0, panel.offsetTop - waitingTopRef.current) : 0;
    const startTotal = inPlaceReveal ? targetTotal : Math.max(0, workingTotalRef.current - growth);
    workingTotalRef.current = startTotal;
    if (!working && startTotal === 0) {
      workingProgressRef.current = 0;
      setRenderedWorking(false);
      return;
    }
    const scroll = scrollContainerRef?.current;
    const pinned = !working && scroll && isTranscriptPinned(scroll) && scroll.scrollHeight > scroll.clientHeight;
    element.style.justifyContent = working || pinned ? "" : "flex-start";
    const startProgress = growth > 0 && startTotal < WORKING_INDICATOR_HEIGHT ? 0 : workingProgressRef.current;
    const distance = inPlaceReveal ? 1 - startProgress : Math.abs(targetTotal - startTotal) / WORKING_INDICATOR_TOTAL_HEIGHT;
    const duration = Math.max(60, Math.round(WORKING_INDICATOR_DURATION_MS * distance));
    applyWorkingIndicatorFrame(element, workingInnerRef.current, startTotal, startProgress);
    notifyTranscriptContentGrowth(panelRef.current, { syncOnly: true });

    let startTime: number | null = null;
    const step = (now: number) => {
      if (startTime === null) startTime = now - 16;
      const t = duration > 0 ? Math.min(1, Math.max(0, now - startTime) / duration) : 1;
      const eased = easeOutCubic(t);
      const progress = startProgress + (targetProgress - startProgress) * eased;
      // Fade the label ahead of the closing edge so it isn't visibly cut off.
      const heightProgress = working ? eased : t * t * (3 - 2 * t);
      const total = inPlaceReveal || t >= 1
        ? targetTotal
        : Math.max(0, Math.round(startTotal + quantizeTransitionStep(targetTotal - startTotal, heightProgress, scrollPixelStep(), !working)));
      const totalChanged = total !== workingTotalRef.current;
      workingProgressRef.current = progress;
      workingTotalRef.current = total;
      if (t < 1) {
        applyWorkingIndicatorFrame(element, workingInnerRef.current, total, progress);
        if (totalChanged) notifyTranscriptContentGrowth(panelRef.current, { syncOnly: true });
        workingRafRef.current = requestAnimationFrame(step);
      } else {
        workingRafRef.current = null;
        if (working) {
          clearWorkingIndicatorStyles(element, workingInnerRef.current);
          if (totalChanged) notifyTranscriptContentGrowth(panelRef.current, { syncOnly: true });
        } else {
          applyWorkingIndicatorFrame(element, workingInnerRef.current, 0, 0);
          if (totalChanged) notifyTranscriptContentGrowth(panelRef.current, { syncOnly: true });
          setRenderedWorking(false);
        }
      }
    };
    workingRafRef.current = requestAnimationFrame(step);
  }, [working, reduceMotion, workingInPlace, scrollContainerRef]);

  return (
    <div ref={panelRef} className={`workspace-details ${open ? "open" : ""}`}>
      {renderedWorking && (
        <div
          ref={workingRef}
          className="working-indicator"
          role="status"
          aria-live="polite"
          aria-label={workingBaseText !== null ? displayedWorkingText : undefined}
        >
          <div ref={workingInnerRef} className="working-indicator-inner">
            {workingBaseText !== null ? (
              <>
                <span className="working-indicator-label">{workingBaseText}</span>
                <span className="working-indicator-dots" aria-hidden="true">
                  <span className="working-indicator-dot">.</span>
                  <span className="working-indicator-dot">.</span>
                  <span className="working-indicator-dot">.</span>
                </span>
              </>
            ) : (
              displayedWorkingText
            )}
          </div>
        </div>
      )}
      <div className="workspace-details-summary">
        <button
          type="button"
          className="workspace-details-trigger"
          onClick={onToggle}
          aria-expanded={open}
        >
          <span>{label ?? t("工作区与会话信息")}</span>
          <ChevronRight size={12} className={`workspace-details-chevron ${open ? "open" : ""}`} />
        </button>
        {summaryAction}
      </div>

      <AnimatedDisclosure
        open={open}
        panelRef={panelRef}
        scrollContainerRef={scrollContainerRef}
        onBeforeToggle={onBeforeToggle}
        onAfterToggle={onAfterToggle}
      >
        <div className="workspace-details-body">{children}</div>
      </AnimatedDisclosure>
    </div>
  );
};

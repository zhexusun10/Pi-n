import { t } from "../../../i18n";
import React, { useRef, useEffect, useLayoutEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { useReducedMotion } from "motion/react";
import { notifyTranscriptContentGrowth } from "../../../services/transcriptScroll";
import { quantizeTransitionStep, scrollPixelStep } from "../../../services/pixelQuantization";
import { AnimatedDisclosure } from "../../AnimatedDisclosure";

const WORKING_INDICATOR_HEIGHT = 24;
const WORKING_INDICATOR_MARGIN_BOTTOM = 6;
const WORKING_INDICATOR_TOTAL_HEIGHT = WORKING_INDICATOR_HEIGHT + WORKING_INDICATOR_MARGIN_BOTTOM;
const WORKING_INDICATOR_PADDING_Y = 3;
const WORKING_INDICATOR_DURATION_MS = 200;

function easeOutCubic(t: number): number {
  const inv = 1 - t;
  return 1 - inv * inv * inv;
}

/** Quantize the working indicator's combined height + bottom margin to integer
 * pixels so bottom-pinned scrollHeight rounding never jitters the footer row. */
function applyWorkingIndicatorFrame(element: HTMLDivElement, totalHeight: number, progress: number) {
  const height = Math.min(WORKING_INDICATOR_HEIGHT, totalHeight);
  const marginBottom = Math.max(0, totalHeight - WORKING_INDICATOR_HEIGHT);
  const paddingY = Math.min(WORKING_INDICATOR_PADDING_Y, Math.floor(height / 2));
  element.style.height = `${height}px`;
  element.style.marginBottom = `${marginBottom}px`;
  element.style.paddingTop = `${paddingY}px`;
  element.style.paddingBottom = `${paddingY}px`;
  element.style.overflow = "hidden";
  element.style.opacity = String(progress);
  element.style.transform = progress < 1 ? `translateX(${(-4 * (1 - progress)).toFixed(2)}px)` : "";
}

function clearWorkingIndicatorStyles(element: HTMLDivElement) {
  element.style.height = "";
  element.style.marginBottom = "";
  element.style.paddingTop = "";
  element.style.paddingBottom = "";
  element.style.overflow = "";
  element.style.opacity = "";
  element.style.transform = "";
}

interface WorkspaceDetailsPanelProps {
  /** Controlled by the workbench so at most one footer disclosure is expanded. */
  open: boolean;
  onToggle: () => void;
  showWorking?: boolean;
  compacting?: boolean;
  /** Overrides the generic Working label for a known lifecycle phase. */
  workingLabel?: string;
  /** Defaults to the node wording; Planner turns may use different workspaces. */
  label?: string;
  summaryAction?: React.ReactNode;
  children: React.ReactNode;
  scrollContainerRef?: React.RefObject<HTMLDivElement | null>;
  style?: React.CSSProperties;
  onBeforeToggle?: () => void;
  onAfterToggle?: () => void;
}

export const WorkspaceDetailsPanel: React.FC<WorkspaceDetailsPanelProps> = ({
  open,
  onToggle,
  showWorking,
  compacting,
  workingLabel,
  label,
  summaryAction,
  children,
  scrollContainerRef,
  style,
  onBeforeToggle,
  onAfterToggle,
}) => {
  const panelRef = useRef<HTMLDivElement>(null);
  const workingRef = useRef<HTMLDivElement>(null);
  const workingRafRef = useRef<number | null>(null);
  const reduceMotion = useReducedMotion();
  const working = Boolean(showWorking);
  const [renderedWorking, setRenderedWorking] = useState(working);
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

  const instantHideWorking = !working && Boolean(reduceMotion);
  if (working && !renderedWorking) {
    setRenderedWorking(true);
  } else if (instantHideWorking && renderedWorking) {
    setRenderedWorking(false);
  }

  useEffect(() => () => {
    if (workingRafRef.current !== null) {
      cancelAnimationFrame(workingRafRef.current);
      workingRafRef.current = null;
    }
  }, []);

  useLayoutEffect(() => {
    const cancel = () => {
      if (workingRafRef.current !== null) {
        cancelAnimationFrame(workingRafRef.current);
        workingRafRef.current = null;
      }
    };
    if (reduceMotion) {
      cancel();
      prevWorkingRef.current = working;
      workingProgressRef.current = working ? 1 : 0;
      workingTotalRef.current = working ? WORKING_INDICATOR_TOTAL_HEIGHT : 0;
      if (workingRef.current) clearWorkingIndicatorStyles(workingRef.current);
      if (!working) setRenderedWorking(false);
      return;
    }
    if (working === prevWorkingRef.current) return;
    cancel();
    prevWorkingRef.current = working;

    const element = workingRef.current;
    if (!element) {
      workingProgressRef.current = working ? 1 : 0;
      workingTotalRef.current = working ? WORKING_INDICATOR_TOTAL_HEIGHT : 0;
      if (!working) setRenderedWorking(false);
      return;
    }

    const startProgress = workingProgressRef.current;
    const targetProgress = working ? 1 : 0;
    const startTotal = workingTotalRef.current;
    const targetTotal = working ? WORKING_INDICATOR_TOTAL_HEIGHT : 0;
    const duration = Math.max(
      60,
      Math.round((WORKING_INDICATOR_DURATION_MS * Math.abs(targetTotal - startTotal)) / WORKING_INDICATOR_TOTAL_HEIGHT),
    );
    applyWorkingIndicatorFrame(element, startTotal, startProgress);

    let startTime: number | null = null;
    const step = (now: number) => {
      if (startTime === null) startTime = now;
      const t = duration > 0 ? Math.min(1, (now - startTime) / duration) : 1;
      const eased = easeOutCubic(t);
      const progress = startProgress + (targetProgress - startProgress) * eased;
      const pixelStep = scrollPixelStep();
      const total = t >= 1
        ? targetTotal
        : Math.max(0, Math.round(startTotal + quantizeTransitionStep(targetTotal - startTotal, eased, pixelStep, !working)));
      const totalChanged = total !== workingTotalRef.current;
      workingProgressRef.current = progress;
      workingTotalRef.current = total;
      if (t < 1) {
        applyWorkingIndicatorFrame(element, total, progress);
        if (totalChanged) notifyTranscriptContentGrowth(panelRef.current);
        workingRafRef.current = requestAnimationFrame(step);
      } else {
        workingRafRef.current = null;
        if (working) {
          clearWorkingIndicatorStyles(element);
          if (totalChanged) notifyTranscriptContentGrowth(panelRef.current);
        } else {
          applyWorkingIndicatorFrame(element, 0, 0);
          setRenderedWorking(false);
        }
      }
    };
    workingRafRef.current = requestAnimationFrame(step);
  }, [working, reduceMotion]);

  return (
    <div ref={panelRef} className={`workspace-details ${open ? "open" : ""}`} style={style}>
      {renderedWorking && (
        <div
          ref={workingRef}
          className="working-indicator"
          role="status"
          aria-live="polite"
          aria-label={workingBaseText !== null ? displayedWorkingText : undefined}
        >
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

import { t } from "../../../i18n";
import React, { useRef, useEffect, useCallback } from "react";
import { ChevronRight } from "lucide-react";
import { motion, AnimatePresence, useReducedMotion } from "motion/react";
import { notifyTranscriptContentGrowth } from "../../../services/transcriptScroll";
import { AnimatedDisclosure } from "../../AnimatedDisclosure";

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
  onBeforeToggle,
  onAfterToggle,
}) => {
  const panelRef = useRef<HTMLDivElement>(null);
  const workingObserverRef = useRef<ResizeObserver | null>(null);
  const reduceMotion = useReducedMotion();
  // The indicator lives above the footer. Keep a following conversation pinned
  // while its height animates in/out, so the details button does not slide away.
  const setWorkingRef = useCallback((element: HTMLDivElement | null) => {
    workingObserverRef.current?.disconnect();
    workingObserverRef.current = null;
    if (!element) return;
    const observer = new ResizeObserver(() => notifyTranscriptContentGrowth(panelRef.current));
    observer.observe(element);
    workingObserverRef.current = observer;
  }, []);
  useEffect(() => () => workingObserverRef.current?.disconnect(), []);

  const workingText = compacting ? "Compacting…" : (workingLabel ?? "Working…");
  const workingBaseText = workingText.endsWith("…")
    ? workingText.slice(0, -1)
    : workingText.endsWith("...")
      ? workingText.slice(0, -3)
      : null;

  return (
    <div ref={panelRef} className={`workspace-details ${open ? "open" : ""}`}>
      <AnimatePresence initial={false}>
        {showWorking && (
          <motion.div
            ref={setWorkingRef}
            className="working-indicator"
            role="status"
            aria-live="polite"
            aria-label={workingBaseText !== null ? workingText : undefined}
            initial={reduceMotion ? false : {
              opacity: 0, x: -4, height: 0, marginBottom: 0, paddingTop: 0, paddingBottom: 0,
            }}
            animate={{ opacity: 1, x: 0, height: 24, marginBottom: 6, paddingTop: 3, paddingBottom: 3 }}
            exit={reduceMotion ? { opacity: 0 } : {
              opacity: 0, x: -4, height: 0, marginBottom: 0, paddingTop: 0, paddingBottom: 0,
            }}
            transition={{ duration: reduceMotion ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
            style={{ overflow: "hidden" }}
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
              workingText
            )}
          </motion.div>
        )}
      </AnimatePresence>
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

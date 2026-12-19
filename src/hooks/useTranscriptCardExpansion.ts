import { useCallback, useLayoutEffect, useMemo, useRef } from "react";
import type { TranscriptItem } from "../types";
import type { CardsTransitionPhase } from "../components/activity-summary/rowGeometry";
import { useAutoExpandCot } from "../services/displayPreferences";

/** Keep a live thought open as it finishes, but don't treat a summary replay
 * as a new thought. Explicit disclosures belong to the reader, not the stream. */
export function useTranscriptCardExpansion(
  rows: TranscriptItem[], manual: Map<string, boolean>, phase: CardsTransitionPhase, expansionVersion: number,
) {
  const autoExpand = useAutoExpandCot();
  const previous = useRef(new Map<string, boolean>());
  const defaults = useMemo(() => {
    const next = new Map<string, boolean>();
    let changed = false;
    const remember = (item: TranscriptItem, visible: boolean) => {
      if (item.type !== "thinking") return;
      const prior = previous.current.get(item.id);
      // A running card can start following when revealed. Once it finishes,
      // keep the state in which it was seen, even across a footer toggle.
      // Only the foreground Planner supplies unannotated, already-live rows.
      const open = autoExpand && (item.status === "running"
        ? visible
        : prior ?? (visible && phase === "idle" && (item.defaultExpanded ?? true)));
      next.set(item.id, open);
      if (prior !== open) changed = true;
    };
    for (const row of rows) {
      if (row.type === "activity_summary") {
        // Preserve the outgoing height through the last frame of a collapse.
        const visible = phase !== "idle" || manual.get(row.id) === true;
        for (const child of row.summaryItems ?? []) remember(child, visible);
      } else {
        remember(row, true);
      }
    }
    // Preserve the child getter for memoized tool rows on streaming text updates.
    return changed || next.size !== previous.current.size ? next : previous.current;
  }, [rows, phase, manual, expansionVersion, autoExpand]);
  useLayoutEffect(() => { previous.current = defaults; }, [defaults]);
  return useCallback((id: string) => manual.get(id) ?? defaults.get(id), [manual, defaults]);
}

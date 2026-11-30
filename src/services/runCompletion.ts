import type { Snapshot } from "../types";
import { runHasLiveWork } from "../lib/runPhase";

export function isCompletionNotificationPhase(phase: string, snapshot?: Pick<Snapshot, "planType" | "config"> | null): boolean {
  return phase === "completed" || phase === "followup" ||
    (phase === "awaiting_approval" && snapshot?.planType !== "serial" && !snapshot?.config?.autoApprove);
}

export interface RunCompletionEvidence { key: string; sequence: number }

/** A settled phase alone is not a new result. Use the terminal event identity,
 * not sidebar activity, output bytes, or unrelated edits such as renames. */
export function runCompletionEvidence(snapshot: Snapshot): RunCompletionEvidence | undefined {
  if (!isCompletionNotificationPhase(snapshot.phase, snapshot) || runHasLiveWork(snapshot.phase, snapshot)) return;
  const approval = snapshot.phase === "awaiting_approval";
  const superseded = new Set(snapshot.supersededExecutionIds);
  for (let i = snapshot.events.length - 1; i >= 0; i--) {
    const event = snapshot.events[i];
    const evidence = () => ({ key: `event:${event.sequence}`, sequence: event.sequence });
    switch (event.type) {
      case "created":
      case "graph_revised":
      case "planner_review_finished":
        if (event.planning?.status === "success") return evidence();
        if (event.planning?.status === "failed") return;
        break;
      case "planning_failed":
      case "planner_turn_aborted":
        return;
      case "finished":
      case "merger_finished":
        if (!approval && !superseded.has(event.execution_id ?? "")) return evidence();
        break;
      case "failed":
      case "merger_failed":
        if (!approval && !superseded.has(event.execution_id ?? "")) return;
        break;
      case "publication_completed":
      case "result_execution_finished":
        if (!approval) return evidence();
        break;
      case "publication_failed":
      case "result_execution_failed":
        if (!approval) return;
        break;
    }
  }
  // A lightweight projection may describe an execution without its terminal
  // event. Its durable identity/status still provides a stable watermark.
  const sequence = snapshot.events.at(-1)?.sequence ?? 0;
  if (approval) return snapshot.planning?.status === "success" ? { key: `plan:${snapshot.planning.planningId}`, sequence } : undefined;
  const terminal = [...snapshot.executions, ...(snapshot.mergers ?? [])]
    .filter(execution => execution.completedAt != null && !superseded.has(execution.id))
    .reduce<typeof snapshot.executions[number] | undefined>((latest, item) =>
      !latest || item.completedAt! >= latest.completedAt! ? item : latest, undefined);
  return terminal?.status === "completed" ? { key: `execution:${terminal.id}`, sequence } : undefined;
}

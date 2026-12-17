import type { PlanningSummary, Snapshot } from "../types";
import type { ConversationExecution } from "./conversationBranch";
import { runHasLiveWork } from "../lib/runPhase";
import { calculateExecutionDurationMs } from "./sessionMetrics";

/** The footer owns just the current reply, not previous turns in its Pi session. */
export function executionTurnDurationMs(execution?: ConversationExecution) {
  if (execution?.completedAt == null || execution.historyEndOffset != null || execution.startedAt <= 0 ||
      execution.completedAt < execution.startedAt || execution.status === "running" || execution.status === "pending") return;
  const ms = calculateExecutionDurationMs(execution);
  return ms != null && Number.isFinite(ms) ? ms : undefined;
}

export function plannerTurnDurationMs(turn?: PlanningSummary | null) {
  if (!turn || turn.status === "running" || turn.status === "pending") return;
  const seconds = turn.totalPlanningDuration || turn.roles?.planner?.durationSeconds;
  if (seconds != null && Number.isFinite(seconds) && seconds > 0) return seconds * 1000;
}

/** Count the union of active intervals: parallel nodes share a wall clock,
 * and time waiting for a follow-up or approval is not execution time. */
export function graphExecutionDurationMs(state: Pick<Snapshot, "phase" | "executions" | "mergers" | "events">) {
  if ((state.phase !== "completed" && state.phase !== "followup") || runHasLiveWork(state.phase, state)) return;
  let revision = 0;
  for (let i = state.events.length - 1; i >= 0; i--) {
    if (state.events[i].type === "graph_revised" || state.events[i].type === "manual_graph_revised") {
      revision = state.events[i].timestamp;
      break;
    }
  }
  const attempts = [...state.executions, ...(state.mergers ?? [])].sort((a, b) => a.startedAt - b.startedAt);
  let end = revision, elapsed = 0;
  for (const { startedAt, completedAt } of attempts) {
    if (!startedAt || startedAt < 0 || !completedAt || completedAt <= startedAt || completedAt <= end) continue;
    // An unaffected node can remain running across a manual revision.
    elapsed += completedAt - Math.max(startedAt, end);
    end = completedAt;
  }
  if (elapsed >= 5_000) return elapsed;
}

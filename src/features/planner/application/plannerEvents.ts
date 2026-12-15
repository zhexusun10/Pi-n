import type { PlanMode, PlanStreamEvent, PlanningSummary, Snapshot } from "../../../types";
import { t } from "../../../i18n";
import { appendPlannerError, type PlannerStreamState } from "../../../services/plannerStream";
import { isPlannerStop } from "../../../services/planningRecovery";
import { createPlannerTurn } from "../domain/plannerTurn";

type StreamUpdate = (previous: PlannerStreamState) => PlannerStreamState;
interface PlannerEventTarget {
  current(): boolean;
  deleted(runId: string): boolean;
  canPreview(): boolean;
  confirm(runId: string, repository?: string): void;
  started(runId: string, foreground: boolean): void;
  setRoute(mode: PlanMode): void;
  updateStream(update: StreamUpdate): void;
  queueStream(update: StreamUpdate): void;
  preview(update: (previous: Snapshot) => Snapshot): void;
  complete(snapshot: Snapshot, foreground: boolean): void;
  fail(summary?: PlanningSummary, planningId?: string): void;
}

/** One handler per request. Identity and durable completion survive navigation;
 * only the current owner can change the visible conversation or its preview. */
export function createPlannerEventHandler(target: PlannerEventTarget, revisionId?: string) {
  const turn = createPlannerTurn();
  let owner = revisionId;
  let confirmed = false;
  let closed = false;
  return (event: PlanStreamEvent) => {
    if (closed) return;
    closed = event.type === "complete" || event.type === "error";
    // Pin the identity before any callback can retag the provisional view.
    // A recovered receipt can skip run_started, but cannot change its Run.
    if (event.type === "run_started" || event.type === "complete") {
      const id = event.type === "run_started" ? event.runId : event.snapshot?.runId;
      if (typeof id !== "string" || !id || (owner && owner !== id)) {
        closed = true;
        throw new Error(t("执行记录与请求不匹配"));
      }
      owner = id;
    }
    if (owner && target.deleted(owner)) {
      closed = true;
      return;
    }
    if (event.type === "run_started") {
      if (confirmed) return;
      confirmed = true;
      target.confirm(event.runId);
      target.started(event.runId, target.current());
      return;
    }
    if (event.type === "complete") {
      if (!confirmed) target.confirm(event.snapshot.runId, event.snapshot.config?.repository);
      target.complete(event.snapshot, target.current());
      return;
    }
    if (!target.current()) return;
    switch (event.type) {
      case "error": {
        const message = event.error;
        if (message && !isPlannerStop(message)) target.updateStream(prev => appendPlannerError(prev, message));
        target.fail(event.summary, event.planningId);
        break;
      }
      case "planning_recovery":
        if (event.runId !== owner || !event.planningId) throw new Error(t("执行记录与请求不匹配"));
        target.updateStream(prev => ({ ...prev, recoveringPlanningId: event.planningId }));
        break;
      case "route_decision":
        if (event.planType) target.setRoute(event.planType);
        if (event.planType === "graph") target.updateStream(prev => ({ ...prev, stage: "planning" }));
        break;
      case "planner":
      case "graph_preview": {
        const effects = turn(event, target.canPreview());
        if (effects.preview) target.preview(effects.preview);
        if (effects.stream) {
          if (effects.immediate) target.updateStream(effects.stream);
          else target.queueStream(effects.stream);
        }
        break;
      }
    }
  };
}

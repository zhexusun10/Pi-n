import { useMemo } from "react";
import type { Execution, Snapshot } from "../../../types";
import { attemptSessionContext, sessionContext, sessionTokenUsage } from "../../../utils/tokenUsage";
import { executionSessionTiming, executionSessionUsageThrough } from "../../../services/sessionMetrics";

/** Direct and selected-node details describe a Pi session, not one attempt.
 * Historical attempts must not inherit the latest total or an incomplete sum. */
export function useExecutionSession(
  all: Execution[], execution: Execution | undefined, metrics: Snapshot["runMetrics"], editExecutionId?: string,
) {
  const session = useMemo(() => executionSessionTiming(all, execution), [all, execution]);
  const through = useMemo(() => executionSessionUsageThrough(all, execution), [all, execution]);
  // A rewind removes the latest attempt before dispatch. Its session still owns
  // the usage (including cache warming), but a retained turn may be from a fork.
  const editSessionId = editExecutionId ? all.find(item => item.id === editExecutionId)?.sessionId : undefined;
  const sessionTotal = through.latest || (editSessionId && (!execution || execution.sessionId === editSessionId))
    ? sessionTokenUsage(metrics?.sessionUsage, execution?.sessionId ?? editSessionId) : undefined;
  const usage = sessionTotal ?? through.usage;
  const context = (through.latest ? sessionContext(metrics?.sessionContext, execution?.sessionId) : undefined)
    ?? attemptSessionContext(execution?.metrics);
  // Keep placeholders for unknown usage until the replacement starts.
  return { session, usage, context, showTokens: !!editExecutionId || !execution || through.latest || through.complete };
}

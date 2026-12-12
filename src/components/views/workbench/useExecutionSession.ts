import { useMemo } from "react";
import type { Execution, Snapshot } from "../../../types";
import { attemptSessionContext, sessionContext, sessionTokenUsage } from "../../../utils/tokenUsage";
import { executionSessionTiming, executionSessionUsageThrough } from "../../../services/sessionMetrics";

/** Direct and selected-node details describe a Pi session, not one attempt.
 * Historical attempts must not inherit the latest total or an incomplete sum. */
export function useExecutionSession(all: Execution[], execution: Execution | undefined, metrics: Snapshot["runMetrics"]) {
  const session = useMemo(() => executionSessionTiming(all, execution), [all, execution]);
  const through = useMemo(() => executionSessionUsageThrough(all, execution), [all, execution]);
  const usage = through.latest
    ? sessionTokenUsage(metrics?.sessionUsage, execution?.sessionId) ?? (through.complete ? through.usage : undefined)
    : through.usage;
  const context = (through.latest ? sessionContext(metrics?.sessionContext, execution?.sessionId) : undefined)
    ?? attemptSessionContext(execution?.metrics);
  return { session, usage, context, showTokens: !execution || through.latest || through.complete };
}

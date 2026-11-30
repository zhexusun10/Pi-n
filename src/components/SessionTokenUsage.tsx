import type { SessionContext, TokenUsage } from "../types";
import { formatCacheHitRate, formatContextUsed, formatTokenCount } from "../utils/tokenUsage";

/** Backend-reported usage for the session details panel.
 *  The newest attempt receives the whole resumed session's total; an older
 *  attempt receives only the usage accumulated through it (callers omit the
 *  block when that prefix is unknown). `context` is a per-attempt snapshot,
 *  shown against the model's window. */
export function SessionTokenUsage({ usage, context, modelInfo, showTokens = true }: {
  usage?: TokenUsage | null;
  context?: SessionContext | null;
  modelInfo?: { model: string; thinkingLevel: string } | null;
  /** Older attempts omit an unknowable usage prefix but may still know context. */
  showTokens?: boolean;
}) {
  const showContext = showTokens || Boolean(context);
  // Output already includes reasoning; a zero may mean the provider omitted the breakdown.
  const reasoning = usage?.reasoning ?? 0;
  const reasoningDetail = Number.isSafeInteger(reasoning) && reasoning > 0
    ? ` (${formatTokenCount(reasoning)} Reasoning)` : "";
  return <>
    {showTokens && <>
      <div className="session-details-row">
        <p>Uncached Input: {formatTokenCount(usage?.input)}</p>
        <p>Output: {formatTokenCount(usage?.output)}{reasoningDetail}</p>
      </div>
      <div className="session-details-row">
        <p>Cached Input: {formatTokenCount(usage?.cacheRead)}</p>
        {/* Output in the cache row is the number of tokens written to cache. */}
        <p>Output: {formatTokenCount(usage?.cacheWrite)}</p>
        <p>Hit Rate: {formatCacheHitRate(usage)}</p>
      </div>
    </>}
    {(modelInfo || showContext) && (
      <div className="session-details-row">
        {modelInfo && <>
          <p>Model: {modelInfo.model}</p>
          <p>Thinking Level: {modelInfo.thinkingLevel}</p>
        </>}
        {showContext && <p>Context Used: {formatContextUsed(context)}</p>}
      </div>
    )}
  </>;
}

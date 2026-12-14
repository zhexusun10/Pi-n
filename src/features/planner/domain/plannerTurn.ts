import type { PlanStreamEvent, PlannerAgentEvent, Snapshot } from "../../../types";
import { PlannerGraphEditQueue, plannerEdgeEdits, plannerNodeEdits } from "../../../lib/plannerGraphEdits";
import { closeThinkingItems, splitThinkingTagDelta } from "../../../services/thinkingTranscript";
import { plannerContentSteerId } from "../../../services/plannerText";
import {
  applyPlannerAssistantMessageEnd, applyPlannerCompaction, applyPlannerEntryAppended, applyPlannerExtensionError,
  applyPlannerGraphEditsToState, applyPlannerTextDelta, applyPlannerThinkingUpdate, applyPlannerToolCallUpdate,
  applyPlannerToolExecutionEnd, applyPlannerToolExecutionStart, applyPlannerUserMessageStart, settlePlannerTurn,
  type PlannerStreamState,
} from "../../../services/plannerStream";

type Update<T> = (previous: T) => T;
type PreviewEvent = Extract<PlanStreamEvent, { type: "planner" | "graph_preview" }>;
interface TurnEffects {
  stream?: Update<PlannerStreamState>;
  immediate?: boolean;
  preview?: Update<Snapshot>;
}

function planning(previous: PlannerStreamState): PlannerStreamState {
  return previous.stage === "planning" ? previous : { ...previous, stage: "planning" };
}

/** Consume wire order synchronously. Only the returned state transforms can
 * be batched; they never read from the mutable cursor of a later event. */
export function createPlannerTurn() {
  const pending = new Map<string, Record<string, unknown>>();
  // Anonymous legacy calls may pair by name, never with an identified call.
  const toolKey = (id?: string, name?: string) => id ? `id:${id}` : `name:${name}`;
  const edits = new PlannerGraphEditQueue();
  let inTag = false;
  let authoritative = false;

  function consume(event: PlannerAgentEvent | undefined, previewAllowed: boolean): TurnEffects {
    switch (event?.type) {
      case "extension_error":
        return { immediate: true, stream: prev => applyPlannerExtensionError(prev, event) };
      case "agent_end":
      case "agent_settled":
        return { immediate: true, stream: settlePlannerTurn };
      case "message_start": {
        const message = event.message;
        if (message?.role === "user") {
          const id = plannerContentSteerId(message.content);
          return { immediate: true, stream: prev => applyPlannerUserMessageStart(prev, message.content, id, message.timestamp) };
        }
        if (message?.role === "assistant") {
          pending.clear();
          edits.clear();
          inTag = false;
          return { immediate: true, stream: prev => ({ ...prev, items: closeThinkingItems(prev.items), plannerMessageStart: prev.items.length }) };
        }
        break;
      }
      case "message_update": {
        const update = event.assistantMessageEvent;
        switch (update?.type) {
          case "toolcall_start":
          case "toolcall_end": {
            if (update.type === "toolcall_end") {
              const part = update.toolCall;
              const id = update.id || part?.id;
              const name = update.toolName || part?.name;
              if (id || name) pending.set(toolKey(id, name), update.arguments ?? part?.arguments ?? {});
            }
            return { immediate: true, stream: prev => applyPlannerToolCallUpdate(prev, update) };
          }
          case "thinking_start":
          case "thinking_delta":
          case "thinking_end":
            return { stream: prev => applyPlannerThinkingUpdate(prev, update) };
          case "text_delta": {
            const split = splitThinkingTagDelta(update.delta || "", inTag);
            inTag = split.inTag;
            return { stream: prev => applyPlannerTextDelta(prev, split.thinkChunk, split.textChunk, split.inTag, event.piNTiming) };
          }
        }
        break;
      }
      case "message_end":
        if (event.message?.role === "assistant") return { immediate: true,
          stream: prev => applyPlannerAssistantMessageEnd(prev, event.message, event.piNReceivedAt ?? event.timestamp) };
        break;
      case "tool_execution_start": {
        if (event.args) pending.set(toolKey(event.toolCallId, event.toolName), event.args);
        if (event.toolName === "edit_graph" && !authoritative) edits.start(event.toolCallId);
        return { immediate: true, stream: prev => applyPlannerToolExecutionStart(prev, event) };
      }
      case "tool_execution_end": {
        const { result, toolName, toolCallId } = event;
        const text = (result?.content ?? []).filter(part => part.type === "text").map(part => part.text).join("\n");
        const exitCode = typeof result?.details?.exitCode === "number" ? result.details.exitCode : null;
        const isError = !!(event.isError || result?.isError || (exitCode !== null && exitCode !== 0));
        const truncated = !!(result?.details?.truncation?.truncated || text.includes("[Showing lines") || text.includes("Full output:"));
        const key = toolKey(toolCallId, toolName);
        const args = event.args ?? pending.get(key) ?? {};
        pending.delete(key);
        const effects: TurnEffects = { immediate: true,
          stream: prev => applyPlannerToolExecutionEnd(prev, event, text, exitCode, isError, truncated, args) };
        // Tool cards settle immediately. Only topology changes wait for earlier
        // writes; a server preview supersedes all local replay for this turn.
        if (toolName !== "edit_graph" || authoritative) return effects;
        const ready = edits.finish(toolCallId, { toolName, args, isError });
        if (!previewAllowed) return effects;
        const batches = ready.filter(result => !result.isError).map(result => ({
          nodes: plannerNodeEdits(result.args), edges: plannerEdgeEdits(result.args),
        }));
        if (batches.length) effects.preview = prev => batches.reduce(
          (state, batch) => applyPlannerGraphEditsToState(state, batch.nodes, batch.edges), prev);
        return effects;
      }
      case "compaction_start":
      case "compaction_end":
      case "compaction":
        return { stream: prev => applyPlannerCompaction(prev, event) };
      case "entry_appended":
        if (event.entry?.type === "usage") return { stream: prev => applyPlannerEntryAppended(prev, event) };
        break;
    }
    return {};
  }

  return (event: PreviewEvent, previewAllowed: boolean): TurnEffects => {
    if (event.type === "graph_preview") {
      if (!event.graph) return {};
      authoritative = true;
      edits.clear();
      return previewAllowed ? { preview: prev => ({ ...prev, graph: event.graph, plan: null }) } : {};
    }
    const { stream, ...effects } = consume(event.event, previewAllowed);
    return { ...effects, stream: stream ? prev => stream(planning(prev)) : planning };
  };
}

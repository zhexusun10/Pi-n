import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { useConversationEdits } from "../src/hooks/useConversationEdits.ts";
import { defaultConfig, emptySnapshot, type Execution } from "../src/types.ts";

type Options = Parameters<typeof useConversationEdits>[0];
const message = { id: "msg-initial-goal", parentId: null, role: "user" as const, text: "Original" };
const state = { ...emptySnapshot, runId: "run", approved: true, phase: "completed",
  graph: { originalGoal: message.text, nodes: [{ id: "task", task: message.text }], edges: [] } };

function fixture(overrides: Partial<Options>) {
  let actions!: ReturnType<typeof useConversationEdits>;
  const errors: string[] = [], effects: string[] = [];
  function Harness() {
    actions = useConversationEdits({
      state, routeType: "serial", selected: "", selectedMergerId: "", sessionEntries: [message], effectiveMessages: [message],
      isBootstrapReady: true, repository: "/project", repositoryBlocked: false, plannerRunning: false, active: false,
      foregroundGeneration: { current: 0 },
      setSelectedMergerId: () => { effects.push("merger"); },
      setSessionEntries: () => { effects.push("messages"); }, setGoal: () => { effects.push("goal"); },
      cancelEdit: () => { effects.push("cancel"); }, setError: error => { errors.push(error); },
      startPlanGoal: () => { effects.push("plan"); return { accepted: true, completion: Promise.resolve(true) }; },
      requireRepository: async () => { effects.push("repository"); },
      acceptConversationSnapshot: () => { effects.push("snapshot"); return true; },
      resumeAcceptedConversation: async receipt => { effects.push("resume"); return receipt; },
      run: async work => { effects.push("run"); return (await work()) !== false; },
      ...overrides,
    });
    return null;
  }
  renderToStaticMarkup(createElement(Harness));
  return { actions, errors, effects };
}

for (const reason of ["invalid repository", "running initial turn", "unavailable initial turn"]) {
  test(`a rejected edit reports failure and retains its draft for ${reason}`, async () => {
    const overrides: Partial<Options> = reason === "invalid repository" ? { repositoryBlocked: true, repositoryError: "Offline" }
      : { state: { ...state, executions: reason === "running initial turn" ?
        [{ id: "active", node: "task", status: "running", output: "", startedAt: 1 } as Execution] : [] } };
    const { actions, errors, effects } = fixture(overrides);
    const accepted = await actions.handleEditMessageSubmit(message, "Replacement");
    assert.equal(accepted, false, "transcript editors close unless submission explicitly returns false");
    assert.equal(errors.length, 1);
    assert.deepEqual(effects, [], "a rejected edit does not close or mutate the conversation");
  });
}

for (const fails of [false, true]) {
  test(`leaving a conversation retires a delayed edit preflight ${fails ? "failure" : "success"}`, async () => {
    const gate = Promise.withResolvers<void>();
    const generation = { current: 0 };
    const { actions, errors, effects } = fixture({ routeType: "graph", state: { ...state, planningId: "plan" },
      foregroundGeneration: generation, requireRepository: () => gate.promise });
    const edit = actions.handleEditMessageSubmit(message, "Replacement");
    generation.current++;
    if (fails) gate.reject(new Error("Old workspace unavailable"));
    else gate.resolve();
    assert.equal(await edit, false);
    assert.deepEqual(errors, []);
    assert.deepEqual(effects, []);
  });
}

import type { ConversationSummary, Execution, Snapshot } from "../types";
import { runHasLiveWork, summaryHasWriter } from "../lib/runPhase";
import { snapshotEventSequence } from "./snapshotOrdering";
import { runCompletionEvidence, type RunCompletionEvidence } from "./runCompletion";

export interface RunIndicator { unread: boolean; phase: string; working: boolean; completion?: string }
interface Entry extends RunIndicator {
  durableWorking: boolean;
  latestCompletion?: RunCompletionEvidence;
  observedSequence?: number;
}
type Entries = Record<string, Entry>;
type Summary = Pick<ConversationSummary, "runId" | "phase" | "hasActiveExecutions" | "plannerRunning">;

export function mergeSummaryIndicators(previous: Entries, summaries: Iterable<Summary>, local: ReadonlySet<string>) {
  let next = previous;
  for (const summary of summaries) {
    const { runId, phase } = summary;
    if (!runId || !phase) continue;
    const durableWorking = runHasLiveWork(phase) || summaryHasWriter(summary);
    const working = durableWorking || local.has(runId);
    const current = next[runId];
    if (current?.phase === phase && current.durableWorking === durableWorking && current.working === working) continue;
    if (next === previous) next = { ...previous };
    next[runId] = { ...current, unread: current?.unread ?? false, phase, durableWorking, working };
  }
  return next;
}

function activityKey(snapshot: Snapshot) {
  const work = (executions: Execution[] = []) => executions.map(e => `${e.id}:${e.status}:${e.outputBytes ?? 0}`).join(",");
  return [snapshot.phase, snapshot.approved, snapshotEventSequence(snapshot),
    work(snapshot.executions), work(snapshot.mergers), snapshot.publication?.status ?? ""].join("|");
}

/** Sidebar projection. Activity fingerprints decide unread, never which response wins. */
export class RunIndicators {
  private entries: Entries = {};
  private readonly activity = new Map<string, string>();
  private readonly local = new Map<unknown, string>();
  private readonly listeners = new Set<() => void>();
  get = () => this.entries;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  private set(next: Entries) {
    if (this.entries === next) return;
    this.entries = next;
    this.listeners.forEach(listener => listener());
  }
  seed(summaries: Iterable<Summary>) { this.set(mergeSummaryIndicators(this.entries, summaries, new Set(this.local.values()))); }
  private hasLocal(id: string) {
    for (const owner of this.local.values()) if (owner === id) return true;
    return false;
  }
  observe(snapshot: Snapshot, viewed: boolean) {
    const id = snapshot.runId;
    if (!id) return;
    const priorKey = this.activity.get(id), key = activityKey(snapshot);
    this.activity.set(id, key);
    const prev = this.entries[id];
    const unread = !viewed && Boolean(prev?.unread || (priorKey !== undefined && priorKey !== key));
    const local = this.hasLocal(id), durableWorking = runHasLiveWork(snapshot.phase, snapshot), working = durableWorking || local;
    const evidence = durableWorking ? undefined : runCompletionEvidence(snapshot);
    const priorCompletion = prev?.latestCompletion;
    // Superseding a result can expose an older success in the event log. Do
    // not treat that as another completion, or forget the prior watermark.
    const advanced = evidence && evidence.key !== priorCompletion?.key && evidence.sequence >= (priorCompletion?.sequence ?? 0);
    const latestCompletion = advanced ? evidence : priorCompletion;
    const observedSequence = snapshotEventSequence(snapshot);
    // The first read of a historical Run is a baseline. A fresh Planner or a
    // fast retry can settle before we poll its running snapshot.
    const fastLocalTurn = local && (prev?.observedSequence === undefined
      ? prev?.phase === "planning"
      : evidence && evidence.sequence > prev.observedSequence);
    const completion = advanced && (prev?.durableWorking || priorCompletion || fastLocalTurn)
      ? evidence.key : prev?.completion;
    if (prev?.phase === snapshot.phase && prev.working === working && prev.durableWorking === durableWorking &&
      prev.unread === unread && prev.observedSequence === observedSequence &&
      prev.latestCompletion === latestCompletion && prev.completion === completion) return;
    this.set({ ...this.entries, [id]: { phase: snapshot.phase, unread, durableWorking, working, latestCompletion, completion, observedSequence } });
  }
  clearRunUnread = (id: string) => {
    if (this.entries[id]?.unread) this.set({ ...this.entries, [id]: { ...this.entries[id], unread: false } });
  };
  private syncLocal(id: string) {
    const prev = this.entries[id];
    const working = Boolean(prev?.durableWorking || this.hasLocal(id));
    if (prev?.working !== working) this.set({ ...this.entries, [id]: {
      ...(prev ?? { phase: "planning", unread: false, durableWorking: false }), working,
    } });
  }
  beginLocalWork = (token: unknown, id: string) => {
    if (!id) return;
    const old = this.local.get(token);
    this.local.set(token, id);
    if (old && old !== id) this.syncLocal(old);
    this.syncLocal(id);
  };
  endLocalWork = (token: unknown) => {
    const id = this.local.get(token);
    if (id && this.local.delete(token)) this.syncLocal(id);
  };
  transferLocalWork = (from: string, to: string) => {
    if (!from || !to || from === to) return;
    for (const [token, id] of this.local) if (id === from) this.local.set(token, to);
    this.remove(from);
    if (this.hasLocal(to)) this.syncLocal(to);
  };
  remove(id: string) {
    this.activity.delete(id);
    for (const [token, owner] of this.local) if (owner === id) this.local.delete(token);
    if (!(id in this.entries)) return;
    const next = { ...this.entries };
    delete next[id];
    this.set(next);
  }
}

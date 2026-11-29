import assert from "node:assert/strict";
import test from "node:test";
import { createRunNavigation } from "../src/services/runNavigation.ts";
import { RunSnapshotStore } from "../src/services/runSnapshotStore.ts";
import { RunNotFoundError } from "../src/services/runtime.ts";
import { defaultConfig, emptySnapshot, type Snapshot } from "../src/types.ts";

const snapshot = (runId: string, repository = "/here"): Snapshot => ({ ...emptySnapshot, runId, config: { ...defaultConfig, repository } });
const project = { id: "other", path: "/other", name: "Other", lastOpened: 0, branch: "", clean: false };

function fixture() {
  const store = new RunSnapshotStore(snapshot("initial"));
  const loading: (string | null)[] = [];
  const reads = new Map<string, { signal: AbortSignal; resolve: (s: Snapshot) => void; reject: (e: Error) => void }>();
  // A response may still resolve after an abort (or from a shared transport).
  const navigation = createRunNavigation(store, (id, signal) => new Promise((resolve, reject) => {
    reads.set(id, { signal, resolve, reject });
  }), id => loading.push(id));
  return { store, reads, navigation, loading };
}

test("a late notification cannot switch workspaces or unlock a newer sidebar navigation", async () => {
  const { navigation, reads, loading, store } = fixture();
  const old = navigation.open("notification", { repository: "/here", findProject: () => project, onSelect: () => assert.fail("stale notification") });
  const next = navigation.open("chosen", { repository: "/here", onSelect: () => {} });
  assert.equal(reads.get("notification")!.signal.aborted, true);
  reads.get("notification")!.resolve(snapshot("notification", project.path));
  await old;
  assert.equal(store.getView().runId, "initial");
  assert.deepEqual(loading, ["notification", "chosen"]);
  reads.get("chosen")!.resolve(snapshot("chosen"));
  await next;
  assert.equal(store.getView().runId, "chosen");
  assert.equal(loading.at(-1), null);
});

test("only notification navigation may adopt a validated foreign workspace, using the accepted snapshot", async () => {
  const { navigation, reads, store } = fixture();
  const foreign = snapshot("foreign", project.path);
  const localOpen = navigation.open(foreign.runId, { repository: "/here", onSelect: () => assert.fail("wrong workspace") });
  reads.get("foreign")!.resolve(foreign);
  await localOpen;
  assert.equal(store.getView().runId, "initial");
  let selected: string[] = [];
  const open = navigation.open(foreign.runId, { repository: "/here", findProject: path => path === project.path ? project : undefined,
    onSelect: (s, switched, p) => { assert.ok(switched); selected = [s.phase, p!.path]; } });
  store.commit({ ...foreign, phase: "completed" }); // a newer background commit at the same event sequence
  reads.get("foreign")!.resolve(foreign);
  await open;
  assert.deepEqual(selected, ["completed", "/other"]);
  assert.equal(store.getView().runId, "foreign");
});

test("leaving the view retires an obsolete not-found error without pruning the card", async () => {
  const { navigation, reads, store } = fixture();
  const open = navigation.open("old", { repository: "/here", onSelect: () => assert.fail(), onMissing: store.remove });
  navigation.leave();
  reads.get("old")!.reject(new RunNotFoundError("old"));
  await open;
  assert.equal(navigation.pendingId, null);
  assert.equal(store.isDeleted("old"), false);
  assert.equal(store.getView().runId, "initial");
});

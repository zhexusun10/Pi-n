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

test("an evicted newer projection triggers a single fresh navigation read", async () => {
  for (const catchesUp of [true, false]) {
    const { navigation, reads, store, loading } = fixture();
    const stale = snapshot("chosen");
    const fresh: Snapshot = { ...stale, events: [{ type: "status", sequence: 1, timestamp: 1 }] };
    let error: string | undefined;
    const open = navigation.open("chosen", { repository: "/here", onSelect: () => {}, onError: message => { error = message; } });
    const first = reads.get("chosen")!;
    store.commit(fresh);
    for (let i = 0; i < 64; i++) store.commit(snapshot(`other-${i}`));
    assert.equal(store.latest("chosen"), undefined);

    first.resolve(stale);
    await Promise.resolve();
    const retry = reads.get("chosen")!;
    assert.notEqual(retry, first);
    assert.equal(retry.signal, first.signal);
    assert.deepEqual(loading, ["chosen"]);
    retry.resolve(catchesUp ? fresh : stale);
    await open;
    assert.equal(reads.get("chosen"), retry, "a stale backend does not cause a third read");
    assert.deepEqual(loading, ["chosen", null]);
    assert.equal(store.getView().runId, catchesUp ? "chosen" : "initial");
    if (catchesUp) assert.equal(error, undefined);
    else assert.ok(error, "the retained view must not hide the failed selection");
  }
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

test("navigation refetches a newer snapshot evicted while its first read was pending", async () => {
  const store = new RunSnapshotStore(snapshot("initial"));
  const stale = { ...snapshot("target"), events: [{ sequence: 1, timestamp: 1, type: "status" }] };
  const fresh = { ...stale, phase: "completed", title: "Latest result", events: [{ sequence: 2, timestamp: 2, type: "status" }] };
  let reads = 0;
  const navigation = createRunNavigation(store, async () => {
    if (++reads > 1) return fresh;
    store.commit(fresh);
    for (let i = 0; i < 64; i++) store.commit(snapshot(`background-${i}`));
    assert.equal(store.latest("target"), undefined, "the newer response has left the bounded cache");
    return stale;
  }, () => {});
  let selected: Snapshot | undefined;
  await navigation.open("target", { repository: "/here", onSelect: s => { selected = s; } });
  assert.equal(reads, 2);
  assert.equal(selected?.title, "Latest result");
  assert.equal(store.getView().runId, "target");
});

for (const outcome of ["cancel", "missing", "foreign", "stale"] as const) {
  test(`a navigation refetch handles ${outcome} without selecting an obsolete response`, async () => {
    const store = new RunSnapshotStore(snapshot("initial"));
    const stale = snapshot("target");
    const fresh = { ...stale, events: [{ sequence: 2, timestamp: 2, type: "status" }] };
    const started = Promise.withResolvers<void>(), gate = Promise.withResolvers<Snapshot>();
    let reads = 0, errors = 0, missing = 0;
    const navigation = createRunNavigation(store, async id => {
      if (id === "chosen") return snapshot(id);
      if (++reads === 1) {
        store.commit(fresh);
        for (let i = 0; i < 64; i++) store.commit(snapshot(`other-${i}`));
        return stale;
      }
      started.resolve();
      if (outcome === "cancel") return gate.promise;
      if (outcome === "missing") throw new RunNotFoundError(id);
      return outcome === "foreign" ? snapshot(id, "/other") : stale;
    }, () => {});
    const open = navigation.open("target", { repository: "/here", onSelect: () => assert.fail("obsolete selection"),
      onError: () => { errors++; }, onMissing: id => { missing++; store.remove(id); } });
    await started.promise;
    if (outcome === "cancel") {
      await navigation.open("chosen", { repository: "/here", onSelect: () => {} });
      gate.resolve(fresh);
    }
    await open;
    assert.equal(reads, 2, "refetches are bounded");
    assert.equal(navigation.pendingId, null);
    assert.equal(store.getView().runId, outcome === "cancel" ? "chosen" : "initial");
    assert.equal(missing, outcome === "missing" ? 1 : 0);
    assert.equal(errors, outcome === "foreign" || outcome === "stale" ? 1 : 0);
  });
}

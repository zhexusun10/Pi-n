import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { ConversationIndex } from "../src/features/conversation/conversationIndex.ts";
import { WorkspaceStore } from "../src/features/workspace/workspaceStore.ts";
import { readStorageJson, STORAGE_KEYS, writeStorageJson, writeStorageString } from "../src/services/appStorage.ts";
import { RunSnapshotStore } from "../src/services/runSnapshotStore.ts";
import { DEFAULT_PIN_DOT_COLOR, emptySnapshot } from "../src/types.ts";
import { groupSidebarRuns } from "../src/features/conversation/sidebarGroups.ts";

test("sidebar group offsets preserve pin priority, provisional date and archive isolation", () => {
  const today = new Date(2026, 2, 10).getTime();
  const input = { today, runs: ["early", "new", "hook", "pin", "archived"],
    runCardKeys: { new: `pending-${today}` }, runUpdatedAt: { early: today - 1 },
    archivedRunIds: new Set(["archived"]), hookRuns: new Set(["hook", "pin", "archived"]),
    pinnedRuns: { pin: DEFAULT_PIN_DOT_COLOR } };
  const groups = groupSidebarRuns({ ...input, showArchivedRuns: false });
  assert.deepEqual(groups.map(g => [g.start, ...g.ids]), [[0, "pin"], [1, "hook"], [2, "new"], [3, "early"]]);
  assert.deepEqual(groupSidebarRuns({ ...input, showArchivedRuns: true }), [{ label: "更早", ids: ["archived"], start: 0 }]);
});

function fixture(t: TestContext) {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const values = new Map<string, string>();
  const writes: string[] = [];
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); writes.push(key); },
  } });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  });
  const snapshots = new RunSnapshotStore(emptySnapshot);
  return { index: new ConversationIndex(snapshots), snapshots, writes, values };
}

test("bootstrap hydrates the validated data path and only retains unavailable hints", t => {
  const { snapshots } = fixture(t);
  writeStorageString(STORAGE_KEYS.dataPath, "/old");
  writeStorageJson(STORAGE_KEYS.pinnedRuns, { other: "coral" });
  writeStorageJson(STORAGE_KEYS.archivedRuns, ["offline"]);
  const index = new ConversationIndex(snapshots);
  assert.deepEqual(index.getSnapshot().archivedRuns, ["offline"]);
  assert.deepEqual(index.getSnapshot().pinnedRuns, { other: "coral" });
  writeStorageString(STORAGE_KEYS.dataPath, "/new");
  writeStorageJson(STORAGE_KEYS.workspaceRuns, { "/repo": ["missing", "offline", "current"] });
  writeStorageJson(STORAGE_KEYS.runLabels, { offline: "Cached", current: "Obsolete" });
  writeStorageJson(STORAGE_KEYS.runModes, { offline: "serial" });
  writeStorageJson(STORAGE_KEYS.runLastSentAt, { missing: 1, offline: 2 });
  writeStorageJson(STORAGE_KEYS.pinnedRuns, { missing: "yellow", current: "coral" });
  writeStorageJson(STORAGE_KEYS.archivedRuns, ["missing", "current"]);
  assert.deepEqual(index.getSnapshot().workspaceRuns, {});
  index.restore([{ runId: "current", repository: "/repo", title: "Authoritative", updatedAt: 10 }], ["offline"], snapshots.capture());
  const state = index.getSnapshot();
  assert.deepEqual(state.workspaceRuns, { "/repo": ["offline", "current"] });
  assert.deepEqual(state.runLabels, { offline: "Cached", current: "Authoritative" });
  assert.deepEqual(state.runModes, { offline: "serial" });
  assert.deepEqual(state.archivedRuns, ["current"]);
  assert.deepEqual(state.pinnedRuns, {});
  assert.equal(snapshots.status("offline").suspended, true);
  assert.deepEqual(state.runUpdatedAt, { current: 10, offline: 2 });
  assert.deepEqual(readStorageJson(STORAGE_KEYS.runLastSentAt), { offline: 2 });
  assert.deepEqual(readStorageJson(STORAGE_KEYS.pinnedRuns), {});
  assert.deepEqual(readStorageJson(STORAGE_KEYS.archivedRuns), ["current"]);
  writeStorageString(STORAGE_KEYS.dataPath, "/old");
  assert.deepEqual(readStorageJson(STORAGE_KEYS.pinnedRuns), { other: "coral" });
});

test("a provisional card cannot overwrite a newer cached title from another window", t => {
  const { index, writes } = fixture(t);
  index.recordRunToWorkspace("a", "/repo", "Old title", "serial");
  writeStorageJson(STORAGE_KEYS.runLabels, { a: "Renamed elsewhere" });
  writes.length = 0;
  index.recordRunToWorkspace("pending-1", "/repo", "Not accepted yet", "graph");
  assert.equal(readStorageJson(STORAGE_KEYS.runLabels)?.a, "Renamed elsewhere");
  index.remove(new Set(["pending-1"]));
  assert.equal(writes.length, 0, "creating and cancelling a pending card has no durable changes");
});

test("a provisional card keeps its slot and key without saving the full prompt", t => {
  const { index, values } = fixture(t);
  index.recordRunToWorkspace("a", "/repo", "A", "serial");
  index.pin("a", "/repo", "blue");
  const prompt = "x".repeat(600);
  index.recordRunToWorkspace("pending-1", "/repo", prompt, "graph");
  assert.equal(index.getSnapshot().runLabels["pending-1"], prompt);
  // A concurrent durable update still needs to filter out the pending card.
  index.setLabel("a", "Updated title");
  assert.equal(readStorageJson(STORAGE_KEYS.runLabels)?.a, "Updated title");
  assert.ok([...values.values()].every(value => !value.includes(prompt) && !value.includes("pending-1")));
  const before = index.getSnapshot();
  let changes = 0;
  const unsubscribe = index.subscribe(() => changes++);
  index.replaceProvisional("pending-1", "b", prompt, "/repo");
  assert.equal(changes, 1);
  assert.deepEqual(before.workspaceRuns["/repo"], ["a", "pending-1"]);
  assert.deepEqual(index.getSnapshot().runCardKeys, { b: "pending-1" });
  assert.deepEqual(readStorageJson(STORAGE_KEYS.workspaceRunOrder), { "/repo": ["a", "b"] });
  assert.deepEqual(readStorageJson(STORAGE_KEYS.runModes), { a: "serial", b: "graph" });
  assert.equal(readStorageJson(STORAGE_KEYS.runLabels)?.b, `${prompt.slice(0, 512)}…`);
  unsubscribe();
  index.archive("a", "/repo");
  assert.equal(changes, 1);
  assert.deepEqual(readStorageJson(STORAGE_KEYS.pinnedRuns), {});
});

for (const workspace of [false, true]) test(`${workspace ? "workspace" : "single Run"} deletion prunes metadata in one publication`, t => {
  const { index, snapshots, writes } = fixture(t);
  index.recordRunToWorkspace("keep", "/other", "Keep", "serial");
  index.recordRunToWorkspace("stale-owner", "/repo", "Not confirmed", "serial");
  index.recordRunToWorkspace("pending-1", "/repo", "Delete", "graph");
  index.replaceProvisional("pending-1", "deleted", "Delete", "/repo");
  index.pin("deleted", "/repo", "blue");
  index.noteRunMessage("deleted", "/repo");
  const deleted = new Set(["deleted"]);
  if (workspace) {
    // The server may return IDs that were filed under a different project here.
    index.recordRunToWorkspace("elsewhere", "/other", "Also deleted", "serial");
    index.archive("elsewhere", "/other");
    deleted.add("elsewhere");
  }
  let changes = 0;
  index.subscribe(() => changes++);
  writes.length = 0;
  deleted.forEach(snapshots.remove);
  index.remove(deleted, workspace ? "/repo" : undefined);
  const after = index.getSnapshot();
  assert.equal(changes, 1);
  assert.equal(writes.length, new Set(writes).size, "each changed field is persisted at most once");
  assert.deepEqual(after.workspaceRuns["/repo"], workspace ? undefined : ["stale-owner"]);
  assert.deepEqual(after.workspaceRuns["/other"], ["keep"]);
  assert.deepEqual(after.runLabels, { keep: "Keep", "stale-owner": "Not confirmed" });
  assert.deepEqual(after.runModes, { keep: "serial", "stale-owner": "serial" });
  assert.deepEqual(after.runCardKeys, {});
  assert.deepEqual(after.runUpdatedAt, {});
  assert.deepEqual(after.runLastSentAt, {});
  assert.deepEqual(after.pinnedRuns, {});
  assert.deepEqual(after.archivedRuns, []);
  for (const key of ["workspaceRuns", "workspaceRunOrder", "runLabels", "runModes", "runLastSentAt", "pinnedRuns"] as const) {
    assert.deepEqual(readStorageJson(STORAGE_KEYS[key]), after[key]);
  }
  const count = writes.length;
  index.recordHookRuns("/repo", [{ runId: "deleted", name: "Late Hook" }]);
  index.noteRunMessage("deleted", "/repo");
  index.remove(deleted);
  assert.equal(index.getSnapshot(), after);
  assert.equal(writes.length, count);
});

test("discovery does not restore stale projects cleared while bootstrap was pending", t => {
  const { values } = fixture(t);
  writeStorageJson(STORAGE_KEYS.projects, [{ path: "/stale", name: "Old" }]);
  const workspace = new WorkspaceStore();
  assert.equal(workspace.getSnapshot().length, 1);
  values.delete(STORAGE_KEYS.projects);
  assert.equal(workspace.restore(null, "").discover, true);
  assert.deepEqual(workspace.getSnapshot(), []);
  assert.equal(readStorageJson(STORAGE_KEYS.projects), null, "do not disable discovery before it succeeds");
  workspace.open({ path: "/detected", name: "Found" });
  assert.deepEqual(readStorageJson(STORAGE_KEYS.projects)?.map(item => item.path), ["/detected"]);
});

test("project order survives re-opening an alias and an explicitly empty list suppresses discovery", t => {
  fixture(t);
  const workspace = new WorkspaceStore();
  const first = { path: "C:\\Repo", name: "Repo" };
  assert.equal(workspace.restore(null, "").discover, true);
  workspace.open(first);
  workspace.open({ path: "/other", name: "Other" });
  workspace.reorder(["/other", "c:/repo"], 1, 0);
  workspace.open({ ...first, path: "c:/repo/" });
  assert.deepEqual(new WorkspaceStore().getSnapshot().map(item => item.name), ["Repo", "Other"]);
  workspace.remove(first.path);
  assert.deepEqual(readStorageJson(STORAGE_KEYS.projectOrder), ["/other"]);
  workspace.remove("/other");
  assert.deepEqual(new WorkspaceStore().restore(first, first.path), { repository: "", repoInfo: null, discover: false });
});

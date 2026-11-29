import { useState, useSyncExternalStore } from "react";
import type { Snapshot } from "../types";
import { RunSnapshotStore } from "../services/runSnapshotStore";

export function useSnapshotState(initial: Snapshot) {
  const [store] = useState(() => new RunSnapshotStore(initial));
  const view = useSyncExternalStore(store.subscribeView, store.getView);
  return [view, store.updateView, store] as const;
}

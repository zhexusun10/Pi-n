import { useSyncExternalStore } from "react";
import type { RunSnapshotStore } from "../services/runSnapshotStore";

export function useRunIndicators({ indicators }: RunSnapshotStore) {
  const runIndicators = useSyncExternalStore(indicators.subscribe, indicators.get);
  const { beginLocalWork, endLocalWork, transferLocalWork, clearRunUnread } = indicators;
  return { runIndicators, beginLocalWork, endLocalWork, transferLocalWork, clearRunUnread };
}

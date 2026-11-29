import type { Snapshot } from "../types";

export function snapshotEventSequence(snapshot: Pick<Snapshot, "events">): number {
  return snapshot.events.at(-1)?.sequence ?? 0;
}

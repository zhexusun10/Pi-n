import React, { useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { useRunCompletionNotifications } from "../../src/hooks/useRunCompletionNotifications";
import { useRunIndicators } from "../../src/hooks/useRunIndicators";
import { RunSnapshotStore } from "../../src/services/runSnapshotStore";
import { emptySnapshot, type Execution } from "../../src/types";

const store = new RunSnapshotStore(emptySnapshot);
let sequence = 0;
const commit = (id: string, running: boolean) => store.commit({
  ...emptySnapshot, runId: "run", phase: running ? "running" : "completed",
  events: [{ sequence: ++sequence, timestamp: sequence, type: running ? "started" : "finished", execution_id: id }],
  executions: [{ id, node: "task", startedAt: sequence, completedAt: running ? undefined : sequence,
    status: running ? "running" : "completed", output: "" } as Execution],
});
commit("first", true);

function Notifications() {
  const { runIndicators } = useRunIndicators(store);
  const [enabled, setEnabled] = useState(true);
  const openNotificationRunRef = useRef(() => {});
  useRunCompletionNotifications({ store, runIndicators, runLabels: {}, completionNotifications: enabled, openNotificationRunRef });
  Object.assign((window as any).notificationsAudit, { setEnabled });
  return <output data-working>{String(runIndicators.run?.working)}</output>;
}

const root = createRoot(document.getElementById("root")!);
(window as any).notificationsAudit = { commit, remove: () => store.remove("run"), unmount: () => root.unmount(),
  startLocal: () => store.indicators.beginLocalWork("local", "run"),
  finishLocal: () => { store.indicators.endLocalWork("local"); commit("second", false); },
  rejectLocal: () => store.indicators.endLocalWork("local"),
};
root.render(<Notifications />);

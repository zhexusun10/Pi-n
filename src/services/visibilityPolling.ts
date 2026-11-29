type Visibility = Pick<Document, "hidden" | "addEventListener" | "removeEventListener">;

export type PollingErrorHandler = (error: unknown) => void | PromiseLike<void>;

export type PollingController = (() => void) & {
  wake: () => void;
};

/** Serial polling that suspends while the document is hidden (by default) and
 * catches up immediately when visible again. Returning null settles permanently;
 * returning Infinity suspends timer polling until woken by wake() or visibilitychange.
 * Becoming visible wakes the current cursor immediately, including during an in-flight
 * request; it never starts a second overlapping request.
 */
export function startVisibilityPolling(
  poll: () => Promise<number | null>, initialDelay = 0,
  visibility: Visibility = document, hiddenDelay = Number.POSITIVE_INFINITY,
  onError?: PollingErrorHandler,
): PollingController {
  let stopped = false, busy = false, wake = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const reportHandlerError = (error: unknown) => {
    console.error("Visibility polling error handler failed:", error);
  };
  const reportError = (error: unknown) => {
    stop();
    if (!onError) {
      console.error("Visibility polling stopped after an error:", error);
      return;
    }
    try {
      const result = onError(error);
      if (result) void Promise.resolve(result).catch(reportHandlerError);
    } catch (handlerError) {
      reportHandlerError(handlerError);
    }
  };
  const stop = (() => {
    stopped = true;
    clearTimeout(timer);
    visibility.removeEventListener("visibilitychange", changed);
  }) as PollingController;
  const schedule = (delay: number) => {
    clearTimeout(timer);
    const effective = visibility.hidden ? Math.max(hiddenDelay, delay) : delay;
    if (!Number.isFinite(effective)) return;
    timer = setTimeout(trigger, effective);
  };
  const run = async () => {
    if (stopped) return;
    if (busy) { wake = true; return; }
    busy = true;
    try {
      const delay = await poll();
      if (stopped) return;
      if (delay === null) { stop(); return; }
      const next = wake && !visibility.hidden ? 0 : delay;
      wake = false;
      schedule(next);
    } finally {
      busy = false;
    }
  };
  const trigger = () => { void run().catch(reportError); };
  const changed = () => {
    if (stopped) return;
    if (busy) { if (!visibility.hidden) wake = true; return; }
    schedule(visibility.hidden ? hiddenDelay : 0);
  };
  stop.wake = () => {
    if (stopped) return;
    if (visibility.hidden && !Number.isFinite(hiddenDelay)) return;
    if (busy) { wake = true; return; }
    schedule(0);
  };
  visibility.addEventListener("visibilitychange", changed);
  schedule(initialDelay);
  return stop;
}

/** Empty live pages back off; actual bytes immediately restore the original cadence. */
export function liveOutputDelay(emptyPages: number): number {
  return Math.min(1200, 150 * 2 ** Math.min(3, emptyPages));
}

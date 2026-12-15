// Only backend PI_N_RUNTIME_TRACE=1 turns carry these markers. Never forward
// the event, Run, execution, model labels, user input or DOM text to the log.
export interface TurnTiming {
  turn: string;
  run: string;
  execution?: string;
  mode: 'direct' | 'planner' | 'node';
  stage: 'cold' | 'process' | 'session' | 'resident' | 'home';
  launchAt: number;
  launchMs: number;
  requestMs?: number;
  headersMs?: number;
  streamMs?: number;
  thinkingMs?: number;
  textMs: number;
}

type Start = { sent: number; dispatched: number; execution?: string };
const pending = new Map<string, Start>();
const windows = new Map<string, number[]>();

function record(group: string, ms: number) {
  const samples = windows.get(group) ?? [];
  samples.push(ms);
  if (samples.length > 100) samples.shift();
  windows.set(group, samples);
  return timingPercentiles(samples);
}
const key = (mode: TurnTiming['mode'], run: string) => `${mode}:${run}`;

// Bound bookkeeping even if tracing is disabled, a request fails or the
// conversation is never opened. Only a new, matching foreground turn qualifies.
export function dispatchTiming(mode: TurnTiming['mode'], sent = performance.now()) {
  const dispatched = performance.now();
  return (run: string, execution?: string) => {
    const owner = key(mode, run);
    pending.delete(owner);
    pending.set(owner, { sent, dispatched, execution });
    if (pending.size > 32) pending.delete(pending.keys().next().value!);
  };
}

export function timingPercentiles(values: readonly number[]) {
  const sorted = [...values].sort((a, b) => a - b);
  const percentile = (q: number) => sorted[Math.ceil(q * sorted.length) - 1];
  return { samples: sorted.length, p50: percentile(0.5), p95: percentile(0.95) };
}

export function markTextPaint(marker: TurnTiming, element: HTMLElement) {
  if (!['direct', 'planner', 'node'].includes(marker.mode) ||
      !['cold', 'process', 'session', 'resident', 'home'].includes(marker.stage) ||
      typeof marker.run !== 'string' || typeof marker.turn !== 'string' || !/^[0-9a-f-]{36}$/i.test(marker.turn) ||
      !Number.isSafeInteger(marker.launchAt) || !Number.isSafeInteger(marker.textMs) || marker.textMs < 0) return;
  const owner = key(marker.mode, marker.run);
  const start = pending.get(owner);
  if (!start || (start.execution && start.execution !== marker.execution)) return;
  const commit = performance.now();
  // Epoch bridging is for the local backend only. Do not subtract independent
  // monotonic clocks, match a scrollback row or report a suspended tab.
  const launch = marker.launchAt - performance.timeOrigin;
  if (launch < start.dispatched - 5 || launch + marker.textMs > commit + 5 ||
      commit - start.sent > 300_000 || document.hidden || !element.textContent?.trim()) return;
  requestAnimationFrame(() => {
    if (!element.isConnected || document.hidden || pending.get(owner) !== start) return;
    requestAnimationFrame(() => {
      if (!element.isConnected || document.hidden || pending.get(owner) !== start) return;
      pending.delete(owner);
      const paint = performance.now();
      const ms = Math.round(paint - start.sent);
      const group = `${marker.mode}:${marker.stage}`;
      const fromSend = (offset?: number) => typeof offset === 'number' && Number.isSafeInteger(offset) && offset >= 0
        ? Math.round(launch - start.sent + offset) : undefined;
      // Isolate local delivery and rendering from the provider's wait.
      const textToDomMs = Math.max(0, Math.round(commit - launch - marker.textMs));
      const textToPaintMs = Math.max(0, Math.round(paint - launch - marker.textMs));
      console.info('[Pi^n] [TTFT]', {
        turn: marker.turn, mode: marker.mode, stage: marker.stage,
        dispatchMs: Math.round(start.dispatched - start.sent), engineMs: fromSend(0),
        launchMs: fromSend(marker.launchMs), requestMs: fromSend(marker.requestMs),
        headersMs: fromSend(marker.headersMs), streamMs: fromSend(marker.streamMs),
        thinkingMs: fromSend(marker.thinkingMs), textMs: fromSend(marker.textMs),
        domMs: Math.round(commit - start.sent), paintEstimateMs: ms, ...record(group, ms),
        textToDomMs, textToPaintMs, textToPaint: record(group + ':text', textToPaintMs),
      });
    });
  });
}

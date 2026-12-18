import { randomBytes } from 'node:crypto';
import { addAbortListener } from 'node:events';
import { stripVTControlCharacters } from 'node:util';
import type { TimeoutTool } from './pi-compat.ts';

type Execute = TimeoutTool['execute'];
type Result = Awaited<ReturnType<Execute>>;

interface Running {
  command: string;
  background(): void;
  stop(): Promise<void>;
  signal: AbortSignal;
}

// Leave room within the plugin's 20 KiB notification limit for the envelope.
function notificationTail(text: string) {
  const clean = stripVTControlCharacters(text).replace(/[\x00-\x08\x0b-\x1f]/g, '');
  const entities: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;' };
  const escaped = clean.replace(/[&<>]/g, char => entities[char]);
  let excess = Buffer.byteLength(escaped) - 20000;
  if (excess <= 0) return escaped;
  let offset = 0;
  for (const char of clean) {
    const encoded = entities[char] ?? char;
    offset += encoded.length;
    excess -= Buffer.byteLength(encoded);
    if (excess <= 0) break;
  }
  return '[Output truncated; showing tail]\n' + escaped.slice(offset);
}

// Preserve the foreground tool's output capture, timeout and workspace operations.
// Only the owner of the wait and cancellation changes when a steer arrives.
export class ForegroundBash {
  private readonly foreground = new Set<Running>();
  private readonly background = new Map<string, Running>();

  private readonly launched: (id: string) => void;
  private readonly completed: (id: string, content: string) => void;

  constructor(launched: (id: string) => void, completed: (id: string, content: string) => void) {
    this.launched = launched;
    this.completed = completed;
  }

  steer() {
    for (const job of this.foreground) job.background();
  }

  list() {
    return Array.from(this.background, ([id, job]) => `${id}: ${JSON.stringify(job.command.slice(0, 200))}`);
  }

  stop(id: string) {
    const job = this.background.get(id);
    if (!job) return undefined;
    if (job.signal.aborted) return Promise.resolve(false);
    return job.stop().then(() => true);
  }

  async shutdown() {
    await Promise.all([...this.foreground, ...this.background.values()].map(job => job.stop()));
  }

  async run(execute: Execute, ...[callId, params, signal, update, ctx]: Parameters<Execute>): Promise<Result> {
    if (signal?.aborted) return execute(callId, params, signal, update, ctx);
    const controller = new AbortController();
    const abort = signal && addAbortListener(signal, () => controller.abort(signal.reason));
    const receipt = Promise.withResolvers<Result>();
    const started = performance.now();
    let id: string | undefined;
    const job: Running = {
      command: params.command,
      signal: controller.signal,
      background: () => {
        if (controller.signal.aborted || id) return;
        abort?.[Symbol.dispose]();
        id = randomBytes(8).toString('hex');
        this.foreground.delete(job);
        this.background.set(id, job);
        this.launched(id);
        const output = `Started background bash job ${id}. You will be resumed automatically with the output when the command exits.\nThe command moved to the background because a new user instruction arrived.`;
        receipt.resolve({
          content: [{ type: 'text', text: output }],
          details: { jobId: id },
          structuredContent: { job_id: id, output, exit_code: null, truncated: false, wall_time_seconds: (performance.now() - started) / 1000 },
        });
      },
      stop: async () => {
        controller.abort();
        await done.catch(() => {});
      },
    };
    this.foreground.add(job);
    // Commit the delivery path in the same callback that observes the result.
    // A later finally() leaves a microtask in which steer can claim a finished job.
    const retire = () => {
      abort?.[Symbol.dispose]();
      this.foreground.delete(job);
      if (id) this.background.delete(id);
    };
    const finish = (text: string, exitCode?: number) => {
      if (!id || controller.signal.aborted) return;
      // Output stays data inside the same envelope used for explicit jobs.
      // Keep the tail (including failure status and any full-output path).
      const code = exitCode === undefined ? '' : ` exit_code="${exitCode}"`;
      this.completed(id, `<background-result id="${id}"${code}>\n${notificationTail(text)}\n</background-result>`);
    };
    const done = Promise.resolve().then(() => execute(callId, params, controller.signal,
      update && (value => { if (!id) update(value); }), ctx)).then(result => {
      retire();
      if (id) {
        const value = result.structuredContent;
        const code = value && typeof value === 'object' && 'exit_code' in value ? value.exit_code : undefined;
        finish(result.content.map(block => block.type === 'text' ? block.text : '').join('\n'), typeof code === 'number' ? code : undefined);
      }
      return result;
    }, error => {
      retire();
      finish(`failed: ${error instanceof Error ? error.message : String(error)}`);
      throw error;
    });
    return Promise.race([done, receipt.promise]);
  }
}

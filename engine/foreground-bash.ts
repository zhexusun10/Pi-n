import { randomBytes } from 'node:crypto';
import { addAbortListener } from 'node:events';
import { writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { stripVTControlCharacters } from 'node:util';
import { join } from './bash-output-path.mjs';
import type { TimeoutTool } from './pi-compat.ts';

type Execute = TimeoutTool['execute'];
type Result = Awaited<ReturnType<Execute>>;

type Launched = (id: string, toolCallId: string, started: number, view?: (text: string) => string) => void;
type Completed = (id: string, content: string, result: {
  text: string;
  fullOutputPath?: string;
  truncated: boolean;
  exitCode: number | null;
  status: 'completed' | 'failed' | 'timed_out';
}) => void;

interface Running {
  command: string;
  background(): void;
  stop(): Promise<void>;
  signal: AbortSignal;
}

// Leave room within the plugin's 20 KiB notification limit for the envelope.
function notificationTail(clean: string) {
  const entities: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;' };
  const escaped = clean.replace(/[&<>]/g, char => entities[char]);
  let excess = Buffer.byteLength(escaped) - 20000;
  if (excess <= 0) return { escaped, truncated: false };
  let offset = 0;
  for (const char of clean) {
    const encoded = entities[char] ?? char;
    offset += encoded.length;
    excess -= Buffer.byteLength(encoded);
    if (excess <= 0) break;
  }
  return { escaped: '[Output truncated; showing tail]\n' + escaped.slice(offset), truncated: true };
}

// Preserve the foreground tool's output capture, timeout and workspace operations.
// Only the owner of the wait and cancellation changes when a steer arrives.
export class ForegroundBash {
  private readonly foreground = new Set<Running>();
  private readonly background = new Map<string, Running>();

  private readonly launched: Launched;
  private readonly completed: Completed;

  constructor(launched: Launched, completed: Completed) {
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
    const promoted = [...this.background.keys()];
    await Promise.all([...this.foreground, ...this.background.values()].map(job => job.stop()));
    return promoted;
  }

  async run(execute: Execute, ...[callId, params, signal, update, ctx, view]: [...Parameters<Execute>, view?: (text: string) => string]): Promise<Result> {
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
        this.launched(id, callId, started, view);
        const output = `Started background bash job ${id}. You will be resumed automatically with the output when the command exits.\nThe command moved to the background because a new user instruction arrived.`;
        const details = { jobId: id, bashStatus: 'background' };
        receipt.resolve({
          content: [{ type: 'text', text: output }],
          details,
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
    const finish = (text: string, status: Parameters<Completed>[2]['status'], exitCode?: number,
      truncated = false, output = text) => {
      if (!id || controller.signal.aborted) return;
      // Output stays data inside the same envelope used for explicit jobs.
      // Keep the tail (including failure status and any full-output path).
      const code = exitCode === undefined ? '' : ` exit_code="${exitCode}"`;
      let display = stripVTControlCharacters(text).replace(/[\x00-\x08\x0b-\x1f]/g, '');
      let tail = notificationTail(display);
      let fullOutputPath: string | undefined;
      if (tail.truncated && !truncated) {
        // XML escaping alone can exceed the notification limit. The plugin
        // has no log for this case. Persist its bounded (<= 20 KiB) original
        // before publishing completion, without a shutdown race in between.
        const path = join(tmpdir(), `pi-bash-${randomBytes(8).toString('hex')}.log`);
        try {
          writeFileSync(path, output, { flag: 'wx', mode: 0o600 });
          fullOutputPath = path;
          display += `\n\nFull output: ${path}`;
        } catch {
          display += '\n\nCould not save the full output.';
        }
        tail = notificationTail(display);
      }
      this.completed(id, `<background-result id="${id}"${code}>\n${tail.escaped}\n</background-result>`, {
        text: display, fullOutputPath,
        exitCode: exitCode ?? null, status, truncated: truncated || tail.truncated,
      });
    };
    // Pi throws on timeout. Its last progress snapshot still has the raw
    // output and the truncation flag, including a line-limited short tail.
    let last: Result | undefined;
    const done = Promise.resolve().then(() => execute(callId, params, controller.signal, value => {
      last = value;
      if (!id) update?.(value);
    }, ctx)).then(result => {
      retire();
      if (id) {
        const value = result.structuredContent;
        const code = value && typeof value === 'object' && 'exit_code' in value ? value.exit_code : undefined;
        finish(result.content.map(block => block.type === 'text' ? block.text : '').join('\n'),
          result.isError || (typeof code === 'number' && code !== 0) ? 'failed' : 'completed',
          typeof code === 'number' ? code : undefined, result.details?.truncation?.truncated,
          value && typeof value === 'object' && 'output' in value && typeof value.output === 'string' ? value.output : undefined);
      }
      return result;
    }, error => {
      retire();
      const message = error instanceof Error ? error.message : String(error);
      const block = last?.content[0];
      finish(`failed: ${message}`, /(?:^|\n)(?:Default timeout: )?Command timed out after [^\n]+$/.test(message) ? 'timed_out' : 'failed',
        undefined, last?.details?.truncation?.truncated, block?.type === 'text' ? block.text : undefined);
      throw error;
    });
    return Promise.race([done, receipt.promise]);
  }
}

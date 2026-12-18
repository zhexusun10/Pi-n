import { randomUUID } from 'node:crypto';
import { linkSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import type { ExtensionAPI, SessionManager } from './pi-compat.ts';

type Config = typeof import('../node_modules/pi-simple-timeout/lib/config.ts');
type Manager = Pick<SessionManager, 'getHeader' | 'getBranch' | 'getSessionId' | 'getSessionFile'>;
type Timeout = number | null;

function validId(id: unknown): id is string {
  return typeof id === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(id);
}

// The idle command worker has its own empty Pi session. Only the explicit
// composer binding may select an existing conversation in that process.
function sessionPath(root: string, manager: Manager) {
  const standalone = process.env.PI_N_COMMAND_PROJECT !== undefined;
  const header = manager.getHeader?.();
  const run = standalone ? process.env.PI_N_TIMEOUT_RUN_ID
    : process.env.PI_N_ACTIVE_RUN_ID || (header && 'piNRunId' in header && header.piNRunId);
  const id = standalone ? process.env.PI_N_TIMEOUT_NODE_SESSION_ID : header?.id ?? manager.getSessionId?.();
  if (!run && !standalone && manager.getSessionFile?.() && validId(id)) return join(root, `pi-${id}.json`);
  if (!validId(run)) return;
  if (process.env.PI_N_AGENT_KIND === 'node' || process.env.PI_N_MODE === 'merger') {
    return validId(id) ? join(root, run, `${id}.json`) : undefined;
  }
  return join(root, `${run}.json`);
}

function readTimeout(path: string, config: Config): Timeout | undefined {
  try {
    const value = JSON.parse(readFileSync(path, 'utf8'))?.defaultTimeoutSeconds;
    if (value === null || config.isValidTimeoutSeconds(value)) return value;
  } catch { /* New sessions have no saved value yet. */ }
}

function saveTimeout(path: string, defaultTimeoutSeconds: Timeout, seed = false) {
  const temp = `${path}.${randomUUID()}.tmp`;
  try {
    mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
    writeFileSync(temp, JSON.stringify({ defaultTimeoutSeconds }), { flag: 'wx', mode: 0o600 });
    // A prewarmed process must never overwrite a concurrent /timeout command.
    if (seed) linkSync(temp, path);
    else renameSync(temp, path);
    return true;
  } catch {
    return false;
  } finally {
    try { rmSync(temp, { force: true }); } catch { /* Best effort on read-only filesystems. */ }
  }
}

// Older sessions stored the effective timer only in the model's Bash schema.
// Native Bash and the plugin both say "no default timeout" when the timer
// is off. The plugin adds a background field or advertises its 20 KiB limit.
export function timeoutDeclaration(bash: { parameters: unknown; description?: string }) {
  const schema = bash.parameters as { properties?: { timeout?: { description?: string }; background?: unknown } };
  const field = schema?.properties?.timeout?.description ?? '';
  const seconds = /\bdefault ([\d.]+)s\b/.exec(field)?.[1];
  if (seconds) return { seconds: Number(seconds) };
  if (schema?.properties?.background || bash.description?.includes('20 KiB')) {
    return { seconds: field.includes('no default timeout') ? null : undefined };
  }
}

function recordedTimeout(manager: Manager, config: Config): Timeout | undefined {
  const entries = manager.getBranch();
  for (let i = entries.length - 1; i >= 0; i--) {
    const entry = entries[i];
    const message = entry.type === 'message' ? entry.message : entry.type === 'compaction' ? entry.systemMessage : undefined;
    if (message?.role !== 'system') continue;
    const bash = message.toolsAdded?.find(tool => tool.name === 'bash');
    if (!bash) continue;
    const seconds = timeoutDeclaration(bash)?.seconds;
    if (seconds === null || config.isValidTimeoutSeconds(seconds)) return seconds;
    return;
  }
}

export function createSessionTimeout(pi: ExtensionAPI, config: Config) {
  const root = join(dirname(config.getSettingsPath()), 'timeout-sessions');
  let seconds = config.readTimeoutSettings().defaultTimeoutSeconds;
  let path: string | undefined;
  let localOnly = false;

  function bind(manager: Manager) {
    path = sessionPath(root, manager);
    if (!path) return;
    const saved = readTimeout(path, config);
    if (saved !== undefined) {
      seconds = saved;
      return;
    }
    if (process.env.PI_N_COMMAND_PROJECT !== undefined) return;
    const recorded = recordedTimeout(manager, config);
    if (recorded !== undefined) seconds = recorded;
    if (!saveTimeout(path, seconds, true)) refresh();
  }

  function refresh() {
    if (!path || localOnly) return;
    const saved = readTimeout(path, config);
    if (saved !== undefined) seconds = saved;
  }

  pi.on('session_start', (_event, ctx) => {
    localOnly = false;
    seconds = config.readTimeoutSettings().defaultTimeoutSeconds;
    bind(ctx.sessionManager);
  });
  pi.on('before_agent_start', (_event, ctx) => {
    // Home drafts acquire a Run only on their first send. From then on,
    // pick up idle commands for this session only, never the global default.
    if (!path) bind(ctx.sessionManager);
    else refresh();
  });

  return {
    // A menu can be opened before the next turn following an idle command.
    getTimeoutSeconds() {
      refresh();
      return seconds;
    },
    currentSeconds: () => seconds,
    setTimeoutSeconds(next: Timeout) {
      seconds = next;
      localOnly = !!path && !saveTimeout(path, next);
      if (localOnly) {
        if (process.env.PI_N_COMMAND_PROJECT !== undefined) throw new Error('Could not save the session timeout.');
        return false;
      }
      return config.writeTimeoutSettings({ ...config.readTimeoutSettings(), defaultTimeoutSeconds: next });
    },
  };
}

import { randomUUID } from 'node:crypto';
import { mkdirSync, realpathSync, statSync } from 'node:fs';
import { isAbsolute, join } from 'node:path';
import { Readable, Writable } from 'node:stream';
// The v1 bindings with optional session/fork, not the incompatible v2 preview.
import { agent, ndJsonStream, RequestError } from '@agentclientprotocol/sdk/unstable';
import { z } from 'zod';
import pkg from '../../package.json' with { type: 'json' };
import { resolveAgentDir } from '../agent-dir.mjs';
import { enabledSettings, trackConnection } from './runtime.mjs';

const args = process.argv.slice(3);
const trusted = args.includes('--trust-project');
if (args.some(arg => arg !== '--trust-project')) {
  throw new Error('Usage: node engine/entrypoint.mjs acp [--trust-project] [--t3-config] | acp --add-to-t3');
}

function project(path) {
  if (isAbsolute(path) && statSync(path, { throwIfNoEntry: false })?.isDirectory()) return realpathSync(path);
  throw RequestError.invalidParams(undefined, 'cwd must be an existing absolute directory');
}

// Never bind ACP imports or forks to an enclosing workbench Run.
delete process.env.PI_N_ACTIVE_RUN_ID;
const directory = join(resolveAgentDir(), 'acp-sessions');
const plannerDirectory = join(resolveAgentDir(), 'acp-planner-sessions');
mkdirSync(directory, { recursive: true, mode: 0o700 });
const sessions = new Map();
function session(id) {
  const current = sessions.get(id);
  if (!current) throw RequestError.sessionNotFound(id);
  return current;
}
async function close(id) {
  const current = sessions.get(id);
  if (!current) return {};
  sessions.delete(id);
  await current.close();
  return {};
}

async function open({ params, client, method, signal }) {
  enabledSettings();
  const cwd = project(params.cwd);
  const fork = method === 'session/fork';
  const create = method === 'session/new';
  const { Session } = await import('./session.mjs');
  let manager, file, plannerFile;
  let mode = 'direct';
  if (!create) {
    if (fork && params.cursorId != null) throw RequestError.invalidParams(undefined, 'Only whole-session forks are supported');
    const { SessionManager } = await import('../pi-compat.ts');
    // Never interpret a client-supplied sessionId as a path or a prefix.
    file = SessionManager.findById(cwd, params.sessionId, directory);
    plannerFile = SessionManager.findById(cwd, params.sessionId, plannerDirectory);
    if (!file && !plannerFile) throw RequestError.sessionNotFound(params.sessionId);
    // The two modes share an ACP id, never Pi context. Restore the last active
    // transcript; a Direct fork must never inherit a live graph or its owner.
    if (plannerFile && (!file || statSync(plannerFile).mtimeMs > statSync(file).mtimeMs)) mode = 'compile';
    if (fork && mode === 'compile') throw RequestError.invalidParams(undefined, 'Compile sessions cannot be forked');
    if (!fork) {
      if (sessions.get(params.sessionId)?.turn) throw RequestError.invalidParams(undefined, 'Cannot reload a running session');
      await close(params.sessionId);
    }
    if (fork) {
      manager = SessionManager.forkFrom(file, cwd, directory);
      file = manager.getSessionFile();
      plannerFile = undefined;
    } else manager = mode === 'compile' ? SessionManager.open(plannerFile, plannerDirectory) : SessionManager.open(file, directory);
  }
  const id = manager?.getSessionId() ?? randomUUID();
  if (signal.aborted) throw RequestError.requestCancelled();
  if (sessions.has(id)) throw RequestError.invalidParams(undefined, 'Session already opening');
  const current = new Session({ id, directory, cwd, mode, file, plannerDirectory, plannerFile,
    trusted, mcpServers: params.mcpServers ?? [] }, client);
  sessions.set(id, current);
  try {
    const setup = await current.open(manager, method === 'session/load');
    if (signal.aborted || sessions.get(id) !== current) throw RequestError.requestCancelled();
    return create || fork ? { sessionId: id, ...setup } : setup;
  } catch (error) {
    if (sessions.get(id) === current) await close(id);
    throw error;
  }
}

const app = agent({ name: 'pi-n' })
  .onRequest('initialize', ({ params }) => {
    if (params.protocolVersion < 1) throw RequestError.unsupportedProtocolVersion(params.protocolVersion, [1]);
    return {
      protocolVersion: 1, agentInfo: { name: 'pi-n', title: 'Piⁿ', version: pkg.version },
      agentCapabilities: {
        loadSession: true, promptCapabilities: { image: true, embeddedContext: true }, mcpCapabilities: { http: true },
        sessionCapabilities: { list: {}, resume: {}, fork: {}, close: {} },
      },
      authMethods: params.clientCapabilities?.auth?.terminal ? ['openai-codex', 'openai', 'anthropic'].map(provider => ({
        type: 'terminal', id: provider, name: `Piⁿ · ${provider}`, args: ['login', provider],
      })) : [],
    };
  })
  .onRequest('session/new', open)
  .onRequest('session/load', open)
  .onRequest('session/resume', open)
  .onRequest('session/fork', open)
  .onRequest('session/close', ({ params }) => close(params.sessionId))
  .onRequest('session/list', async ({ params }) => {
    enabledSettings();
    const { SessionManager } = await import('../pi-compat.ts');
    const list = dir => params.cwd ? SessionManager.list(project(params.cwd), dir) : SessionManager.listAll(dir);
    const history = await list(directory);
    if (statSync(plannerDirectory, { throwIfNoEntry: false })) history.push(...await list(plannerDirectory));
    const latest = new Map();
    for (const item of history.sort((a, b) => b.modified - a.modified)) if (!latest.has(item.id)) latest.set(item.id, item);
    return { sessions: [...latest.values()].map(({ id, cwd, name, firstMessage, modified }) => ({
      sessionId: id, cwd, title: name || firstMessage.slice(0, 100), updatedAt: modified.toISOString(),
    })) };
  })
  .onRequest('session/set_config_option', ({ params }) => session(params.sessionId).configure(params))
  .onRequest('session/set_mode', async ({ params }) => {
    const current = session(params.sessionId);
    const { configOptions } = current.configure({ configId: 'mode', value: params.modeId });
    await current.update({ sessionUpdate: 'current_mode_update', currentModeId: current.mode });
    await current.update({ sessionUpdate: 'config_option_update', configOptions });
    return {};
  })
  .onRequest('session/set_model', z.object({ sessionId: z.string(), modelId: z.string() }), async ({ params }) => {
    const current = session(params.sessionId);
    const { configOptions } = current.configure({ configId: 'model', value: params.modelId });
    await current.update({ sessionUpdate: 'config_option_update', configOptions });
    return {};
  })
  .onRequest('session/prompt', ({ params, signal }) => session(params.sessionId).prompt(params.prompt, signal))
  .onNotification('session/cancel', ({ params }) => sessions.get(params.sessionId)?.cancel());

const connection = app.connect(ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin)));
const stop = () => connection.close();
const untrack = trackConnection(sessions, stop);
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.once(signal, stop);
await connection.closed;
untrack();
await Promise.all([...sessions.keys()].map(close));

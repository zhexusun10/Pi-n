// Real production launcher/RPC with a loopback model only. No paid providers.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { randomUUID } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer } from 'node:http';
import { root } from './pi-baseline.mjs';
import { cargoTestEnv } from './cargo.mjs';

const delay = ms => new Promise(completed => setTimeout(completed, ms));

test('NodeAgent refills during execution and model changes retain the unbound ready worker', { timeout: 180000 }, async t => {
  const directory = await mkdtemp(join(tmpdir(), 'pi-n-prewarm-http-'));
  let backend;
  let diagnostics = '';
  let executionSummary;
  let nextModelReceivedAt;
  let plannerReceivedAt;
  let nodeReceivedAt;
  let releaseTurn;
  const turnRelease = new Promise(completed => { releaseTurn = completed; });
  let enteredTurn;
  const turnEntered = new Promise(completed => { enteredTurn = completed; });
  const errors = [];
  const requests = [];
  const homeRequests = [];
  const modelServer = createServer(async (request, response) => {
    try {
      let body = '';
      for await (const chunk of request) body += chunk;
      const value = JSON.parse(body);
      requests.push(value.model);
      if (value.model === 'node-next') {
        if (plannerReceivedAt) nodeReceivedAt ??= Date.now();
        else nextModelReceivedAt ??= Date.now();
      }
      if (value.model === 'planner') plannerReceivedAt ??= Date.now();
      if (value.homeProbe) homeRequests.push(value);
      if (value.model === 'node') {
        enteredTurn();
        await turnRelease;
      }
      const chunk = (delta, finish_reason) => ({ id: 'prewarm-test', object: 'chat.completion.chunk', created: 1,
        model: value.model, choices: [{ index: 0, delta, finish_reason }] });
      const createGraph = value.model === 'planner' && !value.messages.some(message => message.role === 'tool');
      const delta = createGraph ? { role: 'assistant', tool_calls: [{ index: 0, id: 'create-node', type: 'function',
        function: { name: 'edit_graph', arguments: JSON.stringify({ nodes: [{ id: 'A', task: 'Return completed' }] }) } }] }
        : { role: 'assistant', content: 'Completed' };
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end(`data: ${JSON.stringify(chunk(delta, null))}\n\ndata: ${JSON.stringify(chunk({}, createGraph ? 'tool_calls' : 'stop'))}\n\ndata: [DONE]\n\n`);
    } catch (error) {
      errors.push(error);
      response.writeHead(500);
      response.end(String(error));
    }
  });
  try {
    const source = join(directory, 'source');
    const data = join(directory, 'data');
    const agent = join(directory, 'agent');
    await mkdir(source);
    await mkdir(agent);
    await writeFile(join(source, 'base.txt'), 'keep');
    await new Promise(completed => modelServer.listen(0, '127.0.0.1', completed));
    const modelPort = modelServer.address().port;
    const model = id => ({ id, reasoning: false, input: ['text'], contextWindow: 128000, maxTokens: 4096,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } });
    // Exercise the real backend's host-home binding as well as prewarming:
    // HOME is replaced inside a task, so only the bound upstream path can load
    // the newer model definitions after process preparation.
    await mkdir(join(directory, '.pi', 'agent'), { recursive: true });
    await writeFile(join(agent, 'models.json'), JSON.stringify({ providers: { 'prewarm-test': {
      baseUrl: 'http://127.0.0.1:1/v1', api: 'openai-completions', apiKey: 'loopback-only',
      models: [model('old')],
    } } }));
    await writeFile(join(directory, '.pi', 'agent', 'models.json'), JSON.stringify({ providers: { 'prewarm-test': {
      baseUrl: `http://127.0.0.1:${modelPort}/v1`, api: 'openai-completions', apiKey: 'loopback-only',
      models: [model('node'), model('node-next'), model('planner')],
    } } }));
    const listener = createServer();
    await new Promise(completed => listener.listen(0, '127.0.0.1', completed));
    const port = listener.address().port;
    await new Promise(completed => listener.close(completed));
    const target = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, 'backend/target');
    // A developer may be running this test inside an installed Pi^n. Never
    // mix that older runtime/parent session with the just-built backend.
    const env = { ...cargoTestEnv(), HOME: directory, USERPROFILE: directory,
      PI_N_INSTALLATION_ROOT: root, PI_N_TRUSTED_NODE: process.execPath,
      PI_N_DATA_DIR: data, PI_N_PORT: String(port), PI_CODING_AGENT_DIR: agent,
      PI_N_GLOBAL_PI_AGENT_DIR: join(directory, 'global-agent'), PI_N_ISOLATED_PI_MODELS: '0',
      PI_N_NATIVE_RUNTIME_PARENT: join(directory, 'runtime'), PI_N_WORKSPACE_PARENT: join(directory, 'workspaces'),
      NODE_AGENT_MODEL: undefined, PLANNER_MODEL: 'prewarm-test/planner', MERGER_MODEL: 'prewarm-test/node',
      NODE_AGENT_THINKING: 'off', PLANNER_THINKING: 'off', MERGER_THINKING: 'off' };
    backend = spawn(join(target, `debug/pi-n${process.platform === 'win32' ? '.exe' : ''}`), [], {
      cwd: source, env, stdio: ['ignore', 'pipe', 'pipe'],
    });
    backend.stdout.on('data', bytes => { diagnostics += bytes; });
    backend.stderr.on('data', bytes => { diagnostics += bytes; });
    let spawnError;
    backend.on('error', error => { spawnError = error; });
    const post = (command, body) => fetch(`http://127.0.0.1:${port}/api/${command}`, { method: 'POST',
      headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: AbortSignal.timeout(60000) });
    const api = async (command, body = {}) => {
      const response = await post(command, body);
      const payload = await response.json();
      if (!response.ok || payload.error) throw new Error(payload.error || String(response.status));
      return payload.result;
    };
    const until = async (check, label) => {
      const start = Date.now();
      while (Date.now() - start < 60000) {
        if (spawnError) throw spawnError;
        assert.equal(backend.exitCode, null, diagnostics);
        assert.equal(backend.signalCode, null, diagnostics);
        assert.deepEqual(errors, []);
        try {
          if (await check()) return;
        } catch (error) {
          // A stalled loopback fetch must still report the recorded model calls
          // and backend output, not only the abort reason.
          if (error instanceof Error && ['AbortError', 'TimeoutError', 'DOMException'].includes(error.name)) {
            throw new Error(`${label}: ${error.name}: ${error.message}\nmodel calls: ${JSON.stringify(requests)}\n${executionSummary ?? '(no snapshot yet)'}\n${diagnostics}`);
          }
          throw error;
        }
        await delay(50);
      }
      throw new Error(`${label}\nmodel calls: ${JSON.stringify(requests)}\n${executionSummary ?? '(no snapshot yet)'}\n${diagnostics}`);
    };
    await until(async () => { try { await api('snapshot'); return true; } catch { return false; } }, 'Backend not ready');
    // Direct must be ready even without a project. Neither spare invokes a model.
    const readyCount = () => (diagnostics.match(/NodeAgent prewarm ready in /g) || []).length;
    await until(() => diagnostics.includes('Provider/Auth prewarm ready in '), 'Provider/Auth host not prepared');
    await until(() => readyCount() >= 1, 'Direct was not prewarmed before project selection');
    assert.deepEqual(requests, []);
    const config = { repository: source, model: 'prewarm-test/node', thinkingLevel: 'off', maxParallel: 1, maxFeedback: 0,
      autoApprove: false, postTaskReview: false };
    await api('save_config', { config });
    await until(() => diagnostics.includes('Planner prewarm ready in '), 'Planner not prepared');
    assert.equal(readyCount(), 1, 'selecting a project should retain the original Direct spare');
    assert.deepEqual(requests, [], 'preloading must not make model calls');
    const catalog = await api('provider_auth', { version: 1, operation: 'catalog', refresh: false });
    assert.ok(catalog.providers.some(provider => provider.id === 'prewarm-test' && provider.configured));
    assert.equal((diagnostics.match(/Provider\/Auth prewarm ready in /g) || []).length, 1, 'the claimed credential host must not be replenished/duplicated');
    assert.deepEqual(requests, []);
    const state = await api('plan_goal', { goal: 'Return Completed without tools', config, mode: 'serial' });
    await turnEntered;
    await until(() => readyCount() >= 2, 'Replacement was not prepared during the held Serial turn');
    assert.deepEqual(requests, ['node'], 'the replacement must remain idle');
    const nextConfig = { ...config, model: 'prewarm-test/node-next' };
    await api('save_config', { config: nextConfig });
    assert.equal(readyCount(), 2, 'model changes must retain the unbound replacement; no model is loaded yet');
    assert.deepEqual(requests, ['node'], 'configuration warming must also remain idle');
    releaseTurn();
    const waitSerial = async (runId, submittedAt) => {
      await until(async () => {
        const snapshot = await api('snapshot', { runId });
        executionSummary = `executions: ${snapshot.executions.map(value => `${value.node}:${value.status}${value.error ? ` error=${value.error}` : ''}`).join(', ') || '(none)'}`;
        const execution = snapshot.executions.find(value => value.node === 'task' && value.status === 'completed');
        if (!execution) return false;
        const output = await api('get_execution_output', { runId, executionId: execution.id, full: true });
        const events = output.content.split(/\r?\n/).filter(line => line.startsWith('{')).map(JSON.parse);
        const started = events.find(event => event.type === 'pi_n_process_started');
        assert.equal(started.prewarmed, true, 'Serial first turn must claim its independent prepared process');
        assert.equal(started.prewarmStage, 'process');
        assert.equal(started.sessionId, execution.sessionId);
        assert.equal(typeof started.taskBindingMs, 'number');
        // Only the second request gets an immediate reply. Use the backend's
        // receipt timestamp, not the next snapshot poll, and avoid CI timing gates.
        if (submittedAt !== undefined) {
          const first = events.find(event => event.assistantMessageEvent?.type === 'text_delta' && event.assistantMessageEvent.delta?.trim());
          assert.equal(typeof first?.piNReceivedAt, 'number');
          assert.equal(typeof nextModelReceivedAt, 'number');
          t.diagnostic(`Direct POST → loopback: ${nextModelReceivedAt - submittedAt}ms (bind: ${started.taskBindingMs}ms); POST → backend first text: ${first.piNReceivedAt - submittedAt}ms`);
        }
        return true;
      }, 'Serial turn did not complete');
    };
    await waitSerial(state.runId);
    const submittedAt = Date.now();
    const nextState = await api('plan_goal', { goal: 'Return Completed without tools', config: nextConfig, mode: 'serial' });
    await waitSerial(nextState.runId, submittedAt);
    assert.ok(requests.includes('node-next'), 'the retained host must use the newly bound model, not the older model');
    // Windows has no Graph sandbox prerequisite. The direct source-role
    // contract tests Planner on every host without depending on bubblewrap.
    if (process.platform === 'win32') {
      const planningAt = Date.now();
      const graphState = await api('plan_goal', { goal: 'Create one node A without approving execution',
        config: { ...nextConfig, isolateParallelNodes: false }, mode: 'graph' });
      const log = await readFile(join(data, 'planning', graphState.planningId, 'planner.jsonl'), 'utf8');
      const started = log.split(/\r?\n/).filter(line => line.startsWith('{')).map(line => JSON.parse(line))
        .find(event => event.type === 'pi_n_process_started');
      assert.equal(started.prewarmed, true);
      assert.equal(started.prewarmStage, 'process');
      assert.equal(graphState.graph.nodes[0].id, 'A');
      assert.equal(graphState.approved, false);
      assert.equal(typeof plannerReceivedAt, 'number');
      await until(() => diagnostics.includes('Graph node prewarm ready in '), 'No Graph node spare during planning');
      assert.equal(nodeReceivedAt, undefined, 'preparation cannot run an unapproved node');
      const approvedAt = Date.now();
      await api('control', { action: 'approve', runId: graphState.runId });
      await until(async () => {
        const { executions } = await api('snapshot', { runId: graphState.runId });
        const execution = executions.find(item => item.node === 'A' && item.status === 'completed');
        if (!execution) return false;
        const output = await api('get_execution_output', { runId: graphState.runId, executionId: execution.id, full: true });
        const node = output.content.split(/\r?\n/).filter(line => line.startsWith('{')).map(JSON.parse)
          .find(event => event.type === 'pi_n_process_started');
        assert.equal(node.prewarmStage, 'process');
        assert.equal(node.sessionId, execution.sessionId);
        assert.equal(typeof nodeReceivedAt, 'number');
        t.diagnostic(`Compile POST → Planner: ${plannerReceivedAt - planningAt}ms (bind: ${started.taskBindingMs}ms); approval → node: ${nodeReceivedAt - approvedAt}ms (bind: ${node.taskBindingMs}ms)`);
        return true;
      }, 'Prepared Graph node did not finish');
    }
    await t.test('home commands survive plan_goal_stream admission instead of claiming an unbound prewarm', async () => {
      // This extension has no persistent state. A new worker, replayed command
      // or copied transcript cannot reproduce the identity on the wire.
      await mkdir(join(agent, 'extensions'), { recursive: true });
      await writeFile(join(agent, 'extensions/home.ts'), `export default function(pi) {
        let starts = 0, count = 0;
        pi.on('session_start', () => { starts++; });
        const probe = ctx => ({ pid: process.pid, session: ctx.sessionManager.getSessionId(), model: ctx.model.id, starts, count });
        pi.registerCommand('speed-test', { handler: async (_, ctx) => { count++; ctx.ui.notify(JSON.stringify(probe(ctx))); } });
        pi.on('before_provider_request', (event, ctx) => ({ ...event.payload, homeProbe: probe(ctx),
          ...(count % 2 ? { service_tier: 'priority' } : {}) }));
      }`);
      for (const mode of process.platform === 'win32' ? ['serial', 'graph'] : ['serial']) {
        const model = mode === 'serial' ? nextConfig.model : env.PLANNER_MODEL;
        const before = requests.length;
        const start = homeRequests.length;
        let draftId, probe;
        for (let count = 1; count <= 3; count++) {
          const menu = await api('extension_command', { operation: 'catalog', repository: source, mode, home: true,
            draftId, model, thinkingLevel: 'off', plannerWriteTools: false, refresh: count === 2 });
          assert.ok(menu.commands.some(command => command.name === 'speed-test'));
          draftId ??= menu.draftId;
          assert.equal(menu.draftId, draftId);
          const fields = { instance: menu.instance, repository: source, commandId: randomUUID() };
          await api('extension_command', { ...fields, operation: 'execute', text: '/speed-test' });
          const events = [];
          await until(async () => {
            const reply = await api('extension_command', { ...fields, operation: 'poll' });
            events.push(...reply.events);
            return reply.status !== 'pending';
          }, 'Home command did not settle');
          await api('extension_command', { ...fields, operation: 'cancel' });
          const observed = JSON.parse(events.find(event => event.method === 'notify').message);
          probe = { ...(probe ?? observed), starts: 1, count, model: model.split('/')[1] };
          assert.deepEqual(observed, probe);
        }
        assert.equal(requests.length, before, 'commands must not start a model turn');
        const body = { mode, goal: 'Return Completed', extensionDraftId: draftId, config: { ...nextConfig, plannerWriteTools: false } };
        const response = await post('plan_goal_stream', body);
        const frames = (await response.text()).split(/\r?\n/).filter(line => line.startsWith('data: ')).map(line => JSON.parse(line.slice(6)));
        const runId = frames[0]?.runId;
        assert.equal(runId, probe.session);
        assert.notEqual(runId, draftId);
        if (mode === 'serial') {
          const complete = async n => until(async () => {
            const { executions } = await api('snapshot', { runId });
            return executions.length === n && executions.at(-1).status === 'completed';
          }, `Direct turn ${n} did not complete`);
          await complete(1);
          await api('control', { action: 'intervene', node: 'task', instruction: 'Follow up', runId, requestId: randomUUID() });
          await complete(2);
        } else {
          assert.equal(frames.at(-1)?.snapshot?.graph?.nodes[0].id, 'A');
        }
        const calls = homeRequests.slice(start);
        assert.equal(calls.length, 2);
        for (const call of calls) {
          assert.deepEqual(call.homeProbe, probe);
          assert.equal(call.service_tier, 'priority');
          assert.equal(call.model, probe.model);
        }
        const replay = await post('plan_goal_stream', body);
        assert.equal(replay.status, 404, 'a consumed handle must not create a second Run');
        const failure = await replay.json();
        assert.equal(failure.errorInfo.code, 'NOT_FOUND');
        assert.match(failure.error, /Extension draft not found/);
      }
    });
    assert.equal(await readFile(join(source, 'base.txt'), 'utf8'), 'keep');
  } finally {
    releaseTurn();
    if (backend?.pid && backend.exitCode === null && backend.signalCode === null) {
      const exited = once(backend, 'exit');
      if (process.platform === 'win32') {
        try { execFileSync('taskkill', ['/PID', String(backend.pid), '/T', '/F'], { stdio: 'ignore' }); } catch {}
      } else backend.kill('SIGTERM');
      await exited;
    }
    modelServer.closeAllConnections();
    await new Promise(completed => modelServer.close(completed));
    await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  }
});

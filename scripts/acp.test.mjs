import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, linkSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { ask, connect, fixture, launcher, reply } from './fixtures/acp.mjs';

test('ACP negotiates with T3, switches models, streams, gates tools, reloads and cancels Direct turns', { timeout: 45000 }, async t => {
  const f = await fixture();
  let api;
  t.after(async () => { try { await api?.close(); } finally { f.close(); } });
  api = await connect(f);
  const project = { cwd: f.project, mcpServers: [] };
  await assert.rejects(api.call('session/new', { ...project, cwd: 'relative' }), { code: -32602 });
  const { sessionId, configOptions, models } = await api.call('session/new', project);
  const model = configOptions.find(option => option.category === 'model');
  assert.equal(models.currentModelId, model.currentValue);
  const catalog = new Map(models.availableModels.map(entry => [entry.modelId, entry._meta]));
  assert.equal(catalog.get('fixture/small').supportsReasoningEffort, false);
  assert.ok(catalog.get('fixture/vision/test').reasoningEfforts.some(level => level.value === 'low'));
  assert.ok(!catalog.has('fixture/hidden'));
  assert.deepEqual(model.options.map(option => option.value).sort(), ['fixture/small', 'fixture/vision/test']);
  assert.ok(api.updates.some(u => u.availableCommands?.some(c => c.name === 'goal')));
  const set = (configId, value) => api.call('session/set_config_option', { sessionId, configId, value });
  await assert.rejects(set('model', 'fixture/hidden'), { code: -32602 });
  const selected = await set('model', 'fixture/vision/test');
  assert.ok(selected.configOptions.some(option => option.category === 'thought_level'));
  await set('thinking', 'low');
  const proof = join(f.project, 'proof.txt');
  assert.equal((await ask(api, sessionId, 'write-proof')).stopReason, 'end_turn');
  assert.equal(f.requests[0].model, 'vision/test');
  assert.equal(f.requests[0].reasoning_effort, 'low');
  assert.equal(api.approvals[0].toolCall.kind, 'edit');
  assert.equal(api.approvals[0].toolCall.locations[0].path, proof);
  assert.ok(!existsSync(proof));
  assert.equal(reply(api), 'Piⁿ:rejected');
  assert.ok(api.updates.some(u => u.sessionUpdate === 'tool_call_update' && u.status === 'failed'));
  api.updates.length = 0;
  f.allow = true;
  await ask(api, sessionId, 'write-proof');
  assert.equal(readFileSync(proof, 'utf8'), 'Piⁿ ACP ✓\n');
  assert.equal(reply(api), 'Piⁿ:written');
  assert.equal(api.updates.filter(u => u.sessionUpdate === 'agent_message_chunk').length, 2);
  assert.ok(api.updates.some(u => u.sessionUpdate === 'usage_update' && u.size > 0));
  const completed = api.updates.find(u => u.sessionUpdate === 'tool_call_update' && u.status === 'completed');
  assert.ok(completed.content.some(c => c.type === 'diff' && c.path === proof && c.newText === 'Piⁿ ACP ✓\n'));
  await api.close();
  api = await connect(f, 1);
  const listed = await api.call('session/list', { cwd: f.project });
  assert.deepEqual(listed.sessions.map(s => s.sessionId), [sessionId]);
  assert.deepEqual((await api.call('session/list', { cwd: f.home })).sessions, []);
  await assert.rejects(api.call('session/load', { ...project, cwd: f.home, sessionId }), { code: -32002 });
  const loaded = await api.call('session/load', { ...project, sessionId });
  assert.equal(loaded.configOptions.find(option => option.id === 'thinking').currentValue, 'low');
  assert.equal(reply(api), 'Piⁿ:rejectedPiⁿ:written');
  assert.equal(api.approvals.length, 0, 'replay must not re-run tools');
  assert.equal(f.requests.length, 4);
  const fork = await api.call('session/fork', { ...project, sessionId });
  assert.notEqual(fork.sessionId, sessionId);
  await ask(api, fork.sessionId, 'remember-proof');
  assert.match(reply(api), /Piⁿ:remembered$/);
  await api.call('session/close', { sessionId: fork.sessionId });
  const held = ask(api, sessionId, 'hold-open');
  await f.waiting;
  await assert.rejects(ask(api, sessionId, 'busy'), { code: -32602 });
  await api.cancel(sessionId);
  assert.equal((await held).stopReason, 'cancelled');
  assert.equal((await ask(api, sessionId, 'hello')).stopReason, 'end_turn');
  assert.match(reply(api), /Piⁿ:hello$/);
});

test('ACP carries attachments, cancels pending approvals and resumes without replay', { timeout: 30000 }, async t => {
  const f = await fixture();
  const api = await connect(f);
  t.after(async () => { try { await api.close(); } finally { f.close(); } });
  const project = { cwd: f.project, mcpServers: [] };
  const { sessionId } = await api.call('session/new', project);
  const select = value => api.call('session/set_config_option', { sessionId, configId: 'model', value });
  const prompt = [
    { type: 'text', text: 'Look here' },
    { type: 'resource', resource: { uri: 'file:///example.txt', text: 'embedded text' } },
    { type: 'resource_link', uri: 'file:///other.txt', name: 'other' },
    { type: 'image', mimeType: 'image/png', data: 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEElEQVR4nGNgYPiPAw0pCQCpcD/BFMrqcwAAAABJRU5ErkJggg==' },
  ];
  await api.call('session/set_model', { sessionId, modelId: 'fixture/small' });
  const settings = api.updates.find(u => u.sessionUpdate === 'config_option_update').configOptions;
  assert.equal(settings.find(o => o.id === 'model').currentValue, 'fixture/small');
  await assert.rejects(api.call('session/prompt', { sessionId, prompt }), { code: -32602 });
  assert.equal(f.requests.length, 0);
  await select('fixture/vision/test');
  await api.call('session/prompt', { sessionId, prompt });
  const content = JSON.stringify(f.requests[0].messages.at(-1).content);
  assert.match(content, /embedded text/);
  assert.match(content, /other.txt/);
  assert.match(content, /data:image\/png;base64/);
  await api.call('session/close', { sessionId });
  api.updates.length = 0;
  await api.call('session/resume', { ...project, sessionId });
  assert.equal(reply(api), '');
  f.allow = true;
  f.permission = Promise.withResolvers();
  f.decision = Promise.withResolvers();
  const pending = ask(api, sessionId, 'write-proof');
  await f.permission.promise;
  await api.cancel(sessionId);
  assert.equal((await pending).stopReason, 'cancelled');
  f.decision.resolve(); // A late affirmative answer cannot revive the write.
  await ask(api, sessionId, 'hello');
  assert.ok(!existsSync(join(f.project, 'proof.txt')));
});

test('ACP isolates concurrent projects and reports the same resolved path for approval, live results and replay', { timeout: 30000 }, async t => {
  const f = await fixture();
  const longId = `vendor/${'long-model-'.repeat(14)}v1`;
  const modelFile = join(f.agent, 'models.json');
  const config = JSON.parse(readFileSync(modelFile, 'utf8'));
  config.providers.fixture.models.push({ id: longId, name: 'Long ID' });
  writeFileSync(modelFile, JSON.stringify(config));
  const api = await connect(f);
  t.after(async () => { try { await api.close(); } finally { f.close(); } });
  const other = join(f.home, 'other');
  mkdirSync(other);
  const [a, b] = await Promise.all([f.project, other].map(cwd => api.call('session/new', { cwd, mcpServers: [] })));
  const long = b.models.availableModels.find(model => model.name === 'Long ID (fixture)');
  assert.ok(long.modelId.length <= 128, 'T3 must not discard the model');
  const pending = ask(api, a.sessionId, 'hold-open');
  await f.waiting;
  await api.call('session/set_config_option', { sessionId: b.sessionId, configId: 'model', value: long.modelId });
  f.allow = true;
  await ask(api, b.sessionId, 'write-proof-prefixed');
  assert.equal(f.requests.at(-1).model, longId, 'provider still receives its original id');
  await api.call('session/close', { sessionId: a.sessionId });
  assert.equal((await pending).stopReason, 'cancelled');
  const file = join(other, 'proof.txt');
  assert.equal(readFileSync(file, 'utf8'), 'Piⁿ ACP ✓\n');
  assert.ok(!existsSync(join(f.project, 'proof.txt')));
  assert.equal(api.approvals[0].sessionId, b.sessionId);
  assert.equal(api.approvals[0].toolCall.locations[0].path, file);
  const checkPaths = () => {
    const calls = api.updates.filter(u => u.sessionUpdate === 'tool_call');
    assert.deepEqual(calls.map(u => [u.sessionId, u.locations[0].path]), [[b.sessionId, file]]);
    const changes = api.updates.flatMap(u => u.sessionUpdate === 'tool_call_update' ? u.content : []);
    assert.equal(changes.find(c => c.type === 'diff').path, file);
  };
  checkPaths();
  api.updates.length = 0;
  const loaded = await api.call('session/load', { cwd: other, sessionId: b.sessionId, mcpServers: [] });
  assert.equal(loaded.models.currentModelId, long.modelId);
  checkPaths();
});

test('ACP is opt-in and configuration never starts T3 or a worker', { timeout: 15000 }, async t => {
  const f = await fixture();
  t.after(() => f.close());
  const run = (...args) => spawnSync(process.execPath, [launcher, 'acp', ...args], {
    cwd: f.home, env: { ...f.env, PATH: '' }, encoding: 'utf8', timeout: 5000,
  });
  assert.match(run().stderr, /ACP is disabled/);
  const { providerInstances } = JSON.parse(run('--t3-config').stdout);
  assert.deepEqual(Object.keys(providerInstances), ['pi-n']);
  const instance = providerInstances['pi-n'];
  assert.equal(instance.displayName, 'Piⁿ');
  assert.equal(instance.accentColor, '#2B66E5');
  assert.equal(instance.driver, 'acpRegistry');
  assert.equal(instance.config.source, 'local');
  assert.equal(instance.config.commandPath, process.execPath);
  assert.equal(run('--enable').status, 0);
  assert.deepEqual(JSON.parse(readFileSync(join(f.agent, 'acp.json'), 'utf8')),
    { enabled: true, trustProject: false, idleMinutes: 5, maxWorkers: 3 });
  assert.equal(run('--disable').status, 0);
  assert.match(run().stderr, /ACP is disabled/);
  assert.ok(!existsSync(join(f.agent, 'acp-runtime')));
  assert.ok(!existsSync(join(f.home, '.t3')));
});

test('T3 setup is explicit, lossless and idempotent, and never starts T3 or Pi', { timeout: 30000 }, async t => {
  const f = await fixture();
  t.after(() => f.close());
  const home = join(f.home, 'T3 测试');
  const data = join(home, 'userdata');
  const file = join(data, 'settings.json');
  const run = (...args) => spawnSync(process.execPath, [launcher, 'acp', ...args], {
    env: { ...f.env, PATH: '', T3CODE_HOME: home }, cwd: f.home, encoding: 'utf8', timeout: 5000,
  });
  const add = (status, instanceId) => {
    const result = run('--add-to-t3');
    assert.equal(result.status, ['added', 'exists'].includes(status) ? 0 : 1, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout), { status, ...(instanceId ? { instanceId } : {}) });
  };
  add('acp_off');
  assert.equal(run('--enable').status, 0);
  const config = JSON.parse(run('--t3-config').stdout);
  add('missing');
  assert.ok(!existsSync(home));
  mkdirSync(data, { recursive: true });
  add('added', 'pi-n');
  assert.deepEqual(JSON.parse(readFileSync(file, 'utf8')), config);
  if (process.platform !== 'win32') assert.equal(statSync(file).mode & 0o777, 0o600);
  const untouched = '"large": 123456789012345678901, "custom": {"enabled":true}';
  const other = '"other": { "driver":"example", "environment":[{"secret":"private-test-reference"}] }';
  writeFileSync(file, `{${untouched}, "providerInstances":{${other}}}`);
  add('added', 'pi-n');
  const merged = readFileSync(file, 'utf8');
  assert.ok(merged.includes(untouched) && merged.includes(other));
  assert.deepEqual(JSON.parse(merged).providerInstances['pi-n'], config.providerInstances['pi-n']);
  add('exists', 'pi-n');
  assert.equal(readFileSync(file, 'utf8'), merged);
  for (const enabled of [false, true]) {
    const original = JSON.stringify({ providerInstances: { acpRegistry_local_acp: {
      ...config.providerInstances['pi-n'], enabled, displayName: 'My provider', accentColor: '#cc4455',
    } } });
    writeFileSync(file, original);
    add(enabled ? 'exists' : 'disabled', 'acpRegistry_local_acp');
    assert.equal(readFileSync(file, 'utf8'), original);
  }
  for (const [input, status] of [['{', 'invalid'], ['null', 'invalid'], ['{"providerInstances":[]}', 'invalid'],
    ['{"providerInstances":{"pi-n":{"driver":"other"}}}', 'conflict']]) {
    writeFileSync(file, input);
    add(status);
    assert.equal(readFileSync(file, 'utf8'), input);
  }
  rmSync(file);
  const outside = join(f.home, 'outside.json');
  writeFileSync(outside, '{}');
  if (process.platform === 'win32') linkSync(outside, file);
  else symlinkSync(outside, file);
  add('failed');
  assert.equal(readFileSync(outside, 'utf8'), '{}');
  assert.deepEqual(readdirSync(data), ['settings.json']);
  assert.ok(!existsSync(join(f.home, '.t3')));
  assert.ok(!existsSync(join(f.agent, 'acp-runtime')));
  assert.equal(f.requests.length, 0);
});

test('discovery and configuration are worker-free; idle eviction works across ACP connections without losing history', { timeout: 45000 }, async t => {
  const f = await fixture();
  const settings = (enabled, idleMinutes) => writeFileSync(join(f.agent, 'acp.json'),
    JSON.stringify({ enabled, idleMinutes, maxWorkers: 1 }));
  settings(true, 5);
  const a = await connect(f), b = await connect(f);
  t.after(async () => { try { await Promise.all([a.close(), b.close()]); } finally { f.close(); } });
  const open = api => api.call('session/new', { cwd: f.project, mcpServers: [] });
  const [one, two] = await Promise.all([open(a), open(b)]);
  const slots = () => readdirSync(join(f.agent, 'acp-runtime')).filter(name => name.startsWith('slot-'));
  await a.call('session/set_config_option', { sessionId: one.sessionId, configId: 'model', value: 'fixture/vision/test' });
  assert.deepEqual(slots(), []);
  assert.equal(f.requests.length, 0);
  const held = ask(a, one.sessionId, 'hold-open');
  await f.waiting;
  await assert.rejects(ask(b, two.sessionId, 'hello'), /worker limit/);
  assert.equal(f.requests.length, 1);
  await a.cancel(one.sessionId);
  assert.equal((await held).stopReason, 'cancelled');
  f.allow = true;
  await ask(b, two.sessionId, 'write-proof');
  assert.deepEqual(slots(), ['slot-0']);
  await ask(a, one.sessionId, 'hello');
  assert.equal(f.requests.at(-1).model, 'vision/test');
  settings(true, 0);
  await ask(b, two.sessionId, 'remember-proof');
  assert.match(reply(b), /Piⁿ:remembered$/);
  assert.deepEqual(slots(), []);
  await ask(b, two.sessionId, 'remember-proof');
  assert.deepEqual(slots(), []);
  assert.equal(readdirSync(join(f.agent, 'acp-sessions')).length, 2);
  settings(false, 0);
  await assert.rejects(ask(a, one.sessionId, 'hello'), /disabled/);
  assert.deepEqual(slots(), []);
});

test('ACP discovery fails clearly without a usable credential and leaves no probe transcript', { timeout: 15000 }, async t => {
  const f = await fixture();
  writeFileSync(join(f.agent, 'models.json'), '{"providers":{}}');
  const api = await connect(f);
  t.after(async () => { try { await api.close(); } finally { f.close(); } });
  await assert.rejects(api.call('session/new', { cwd: f.project, mcpServers: [] }), { code: -32000 });
  assert.deepEqual(readdirSync(join(f.agent, 'acp-sessions')), []);
});

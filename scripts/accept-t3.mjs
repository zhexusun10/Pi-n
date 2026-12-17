// Opt-in black-box acceptance: requires the actual T3 Code CLI, not an ACP stub.
import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { parseArgs, promisify } from 'node:util';
import { fixture, launcher } from './fixtures/acp.mjs';

const { values } = parseArgs({ options: { browser: { type: 'boolean' }, entrypoint: { type: 'string' } } });
const t3 = process.env.T3_BIN || 't3';
const f = await fixture();
const base = join(f.home, '.t3');
const data = join(base, 'userdata');
const options = { env: { ...f.env, T3CODE_HOME: base }, cwd: f.project, timeout: 45000, windowsHide: true };
const run = async (file, ...args) => (await promisify(execFile)(file, args, options)).stdout.trim();
async function thread(...args) {
  // T3 publishes a provisional 'default' model, then discovers v2 per-model
  // options asynchronously. Retry only pre-launch validation, never a turn.
  for (let i = 0; ; i++) {
    try { return JSON.parse(await run(t3, 'thread', ...args, '--json')); }
    catch (error) {
      if (i >= 12 || !/Advertised models: default\.|rejected options: Unknown option thinking; supported options: mode\./.test(error.stderr)) throw error;
      await delay(600);
    }
  }
}
let server, exit, logs = '';
async function start() {
  const probe = createServer().listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const port = String(probe.address().port);
  probe.close();
  server = spawn(t3, ['--no-browser', '--host', '127.0.0.1', '--port', port, '--auto-bootstrap-project-from-cwd'],
    { cwd: f.project, env: options.env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  exit = once(server, 'close');
  for (const stream of [server.stdout, server.stderr]) stream.on('data', bytes => { logs = (logs + bytes).slice(-4000); });
  for (let i = 0; i < 200 && server.exitCode === null; i++) {
    if (existsSync(join(data, 'server-runtime.json'))) return;
    await delay(100);
  }
  throw new Error('T3 Code did not start');
}
async function stop() {
  if (!server) return;
  server.kill('SIGTERM');
  const timer = setTimeout(() => server.kill('SIGKILL'), 8000);
  await exit;
  clearTimeout(timer);
  server = undefined;
}
async function browserCheck() {
  const { chromium } = await import('@playwright/test');
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ locale: 'en-US' });
  page.setDefaultTimeout(20000);
  try {
    const { origin } = JSON.parse(readFileSync(join(data, 'server-runtime.json'), 'utf8'));
    const { pairUrl } = JSON.parse(await run(t3, 'auth', 'pairing', 'create', '--base-url', origin, '--json'));
    await page.goto(pairUrl);
    await page.getByText('write-proof', { exact: true }).first().click();
    await page.getByText('Piⁿ:remembered', { exact: true }).first().waitFor();
    await page.locator('[data-chat-provider-model-picker-icon] [data-provider-accent-color="#2B66E5" i]').first().waitFor();
    console.log('PASS: the T3 model picker displays the pi-n instance with the Piⁿ blue accent');
    await page.getByText('Fixture Vision (fixture)', { exact: true }).first().click();
    await page.getByText(/Fixture Small/).first().click();
    await page.keyboard.press('Escape');
    const model = page.getByText('Fixture Small (fixture)', { exact: true }).first();
    await model.waitFor();
    const send = async message => {
      await page.getByTestId('composer-editor').last().click();
      await page.keyboard.insertText(message);
      await page.keyboard.press('Enter');
    };
    await send('hold-open');
    await page.getByText('started', { exact: true }).first().waitFor();
    await page.getByRole('button', { name: 'Stop generation', exact: true }).first().click();
    await page.getByRole('button', { name: 'Stop generation', exact: true }).first().waitFor({ state: 'hidden' });
    // T3 hides Stop optimistically. Wait until the cancelled worker has
    // actually exited before testing a fresh turn with a one-slot limit.
    for (let i = 0; i < 100 && readdirSync(join(f.agent, 'acp-runtime')).some(name => name.startsWith('slot-')); i++) {
      await delay(50);
    }
    await send('hello');
    await page.getByText('Piⁿ:hello', { exact: true }).first().waitFor();
    assert.equal(f.requests.at(-1).model, 'small');
    console.log('PASS: T3 web switched models, streamed a partial reply, stopped it and sent the next turn');
    // No assistant text until the end. Each gate holds the provider stream
    // open so a replay or an end-of-turn flush cannot pass this check.
    writeFileSync(join(f.project, 'activity.txt'), 'needle\n');
    await send('progress-proof');
    await page.getByText(/No text or tool calls from the model/).first().waitFor();
    f.progress.start.resolve();
    await page.getByText('Read file', { exact: true }).first().waitFor();
    f.progress.args.resolve();
    await page.getByText(/Read .*activity\.txt/).first().waitFor();
    f.progress.read.resolve();
    await page.getByText('Running grep', { exact: true }).first().waitFor();
    f.progress.search.resolve();
    await page.locator('button[aria-expanded=false]').filter({ hasText: 'Running printf' }).first().click();
    await page.getByText(/Read .*activity\.txt/).first().waitFor();
    await page.getByText('grep -n needle activity.txt', { exact: true }).first().waitFor();
    await page.getByText('printf command-ready', { exact: true }).first().waitFor();
    const answer = page.getByText('Piⁿ:finished', { exact: true });
    assert.equal(await answer.count(), 0);
    f.progress.command.resolve();
    await answer.first().waitFor();
    assert.equal(await page.getByText(/Unsupported ACP update/).count(), 0);
    const results = f.requests.at(-1).messages.filter(message => message.role === 'tool').slice(-3);
    assert.deepEqual(results.map(message => message.content.trim()), ['needle', '1:needle', 'command-ready']);
    console.log('PASS: T3 showed the wait notice, pending read, file, search and command before the final reply');
    await model.click();
    await page.locator('[data-composer-permissions-trigger]').click();
    await page.getByRole('menuitemradio', { name: 'Supervised' }).click();
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Permissions: Supervised' }).first().waitFor();
    const file = join(f.project, 'proof.txt');
    writeFileSync(file, 'protected');
    await send('write-proof again');
    await page.getByRole('button', { name: /^(Decline|Reject)$/ }).first().click();
    await page.getByText('Piⁿ:rejected', { exact: true }).first().waitFor();
    assert.equal(readFileSync(file, 'utf8'), 'protected');
    console.log('PASS: T3 Supervised rejection blocked a real file write');
    await model.click();
    await page.getByRole('button', { name: 'Piⁿ Mode: Direct' }).click();
    await page.getByRole('menuitemradio', { name: 'Compile' }).click();
    await page.keyboard.press('Escape');
    const before = f.requests.length;
    await send('compile-proof');
    await page.getByRole('button', { name: /^(Decline|Reject)$/ }).first().click();
    await page.getByRole('button', { name: 'Stop generation', exact: true }).first().waitFor({ state: 'hidden' });
    assert.equal(f.requests.length, before);
    assert.ok(!existsSync(join(f.project, 'compiled.txt')));
    console.log('PASS: T3 web selected Compile and rejected the whole turn before launching Planner');
  } catch (error) {
    console.error((await page.locator('body').innerText()).slice(-1400).replace(/https?:\/\/\S+/g, '[URL]'));
    throw error;
  } finally { await browser.close(); }
}
try {
  mkdirSync(data, { recursive: true });
  const entry = resolve(values.entrypoint ?? launcher);
  await run(process.execPath, entry, 'acp', '--enable');
  // Exercise the lowest-retention policy: no Pi process may keep context
  // alive for the next turn, even while T3 keeps its connection open.
  writeFileSync(join(f.agent, 'acp.json'), JSON.stringify({ enabled: true, maxWorkers: 1, idleMinutes: 0 }));
  const config = JSON.parse(await run(process.execPath, entry, 'acp', '--t3-config'));
  const { commandPath, commandArgs } = config.providerInstances['pi-n'].config;
  const add = async () => JSON.parse(await run(commandPath, ...commandArgs, '--add-to-t3'));
  assert.deepEqual(await add(), { status: 'added', instanceId: 'pi-n' });
  assert.deepEqual(JSON.parse(readFileSync(join(data, 'settings.json'), 'utf8')), config);
  assert.deepEqual(await add(), { status: 'exists', instanceId: 'pi-n' });
  console.log(`PASS: explicit T3 setup with ${commandArgs.length} launch arguments, no duplicate on retry`);
  await run('git', 'init', '-q');
  await run('git', '-c', 'user.name=ACP', '-c', 'user.email=acp@localhost', 'commit', '--allow-empty', '-qm', 'initial');
  console.log('Testing', await run(t3, '--version'), '→ Local ACP command → Piⁿ Direct + Compile (loopback inference)');
  await start();
  const first = await thread('start', '.', 'write-proof', '--provider', 'pi-n', '--model', 'fixture/vision/test',
    '--option', 'thinking=low', '--wait');
  assert.equal(first.status, 'completed');
  assert.equal(first.reply, 'Piⁿ:written');
  assert.equal(readFileSync(join(f.project, 'proof.txt'), 'utf8'), 'Piⁿ ACP ✓\n');
  assert.equal(f.requests[0].model, 'vision/test');
  assert.equal(f.requests[0].reasoning_effort, 'low');
  assert.ok(f.requests[0].tools.some(t => t.function.name === 'mcp__t3_code__orchestrator_capabilities'));
  assert.ok(f.requests[1].messages.some(message => message.role === 'tool'));
  console.log('PASS: T3 selected the model and thinking level, approved a write and received its streamed reply');
  const transcripts = () => readdirSync(join(f.agent, 'acp-sessions')).filter(name => name.endsWith('.jsonl'));
  const original = transcripts();
  assert.equal(original.length, 1);
  const entries = readFileSync(join(f.agent, 'acp-sessions', original[0]), 'utf8').trim().split('\n').map(line => JSON.parse(line));
  assert.ok(entries.some(e => e.message?.role === 'user' && e.message.piNAcpMessageId), 'T3 must negotiate v2, not silently downgrade');
  await stop();
  await start();
  const next = await thread('send', first.threadId, 'remember-proof', '--wait');
  assert.equal(next.status, 'completed');
  assert.equal(next.reply, 'Piⁿ:remembered');
  assert.deepEqual(transcripts(), original, 'the same Piⁿ session must survive T3 restart');
  console.log('PASS: T3 restarted, loaded the original native session and continued with its history');
  const mcp = await thread('send', first.threadId, 'mcp-proof', '--wait');
  assert.equal(mcp.reply, 'Piⁿ:connected');
  const toolResult = f.requests.at(-1).messages.at(-1);
  assert.equal(toolResult.role, 'tool');
  assert.ok(JSON.stringify(toolResult.content).includes(first.threadId), 'MCP must be bound to this T3 thread');
  assert.deepEqual(transcripts(), original);
  assert.deepEqual(readdirSync(join(f.agent, 'acp-runtime')).filter(name => name.startsWith('slot-')), []);
  console.log('PASS: Piⁿ reconnected to the thread’s MCP server and released its worker after each turn');
  if (values.browser) await browserCheck();
  const compiled = await thread('start', '.', 'compile-proof', '--provider', 'pi-n', '--model', 'fixture/small',
    '--option', 'mode=compile', '--wait');
  assert.equal(compiled.status, 'completed');
  assert.match(compiled.reply, /Planner:reviewed/);
  assert.doesNotMatch(compiled.reply, /private node/);
  assert.equal(readFileSync(join(f.project, 'compiled.txt'), 'utf8'), 'Executed by Runtime\n');
  console.log('PASS: T3 selected Compile, Runtime ran an auto-approved graph and Planner reviewed the result');
  await stop();
  await start();
  const revised = await thread('send', compiled.threadId, 'follow-up', '--wait');
  assert.equal(revised.reply, 'Planner:continued');
  assert.match(JSON.stringify(f.requests.at(-1).messages), /Planner:reviewed/);
  console.log('PASS: T3 resumed the same Compile Planner after restart');
} catch (error) {
  console.error(logs.slice(-1200).replace(/https?:\/\/\S+/g, '[URL]'));
  throw error;
} finally {
  await stop();
  f.close();
}

// Exercise the product renderer, literal native paths and frozen benchmark inputs.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'vite';
import { render } from './render.mjs';
const files = ['reference.zh.txt', 'workflow.zh.txt', 'refined.zh.txt', 'checked.zh.txt',
  'program.zh.txt', 'practical.zh.txt', 'shipping.zh.txt', 'explicit.zh.txt'];
const texts = await Promise.all(files.map(file => readFile(new URL(file, import.meta.url), 'utf8')));
assert.equal(new Set(texts).size, files.length);
// S2 is an archived comparator, no longer the live guide.
const s2 = await readFile(new URL('contract/s2.zh.txt', import.meta.url), 'utf8');
assert.equal(s2.replace('@@POSITION@@', '文末').replace('@@QUESTIONS@@', ''), texts[files.indexOf('explicit.zh.txt')]);
const server = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null } });
try {
  const { ambientHookTemplate } = await server.ssrLoadModule('/src/services/ambientHook.ts');
  const directory = String.raw`D:\用户 文件\@@CURRENT@@\$1`;
  const destination = {
    definitionPath: `${directory}\\hook.json`, scriptsDirectory: `${directory}\\scripts`,
    localData: `${directory}\\localData`, statusPath: `${directory}\\hook-status.json`, dataRoot: '/unrelated/root',
    referenceDirectory: `${directory}\\reference`,
  };
  const request = '保留 @@DATA@@、$& 和 {{payload.ref}}';
  for (const language of ['zh-CN', 'en-US']) {
    const compile = ambientHookTemplate({ ...destination, currentRunId: 'compile-42', currentMode: 'compile' }, request, language);
    assert.ok(compile.includes('compile-42') && compile.includes('"target":"current"') && compile.includes('PI_N_ACTIVE_RUN_ID'));
    assert.match(compile, /Compile.*(?:不是本次编写的|not the writing) Direct/);
    const direct = ambientHookTemplate({ ...destination, currentRunId: 'run-42', currentMode: 'direct' }, request, language);
    assert.match(direct, /defaultTarget (应为|is) current/);
    assert.ok(!direct.includes('PI_N_ACTIVE_RUN_ID'));
    for (const currentRunId of [undefined, 'run-42']) {
      const selected = currentRunId ? {
        currentRunId, sourceLogPath: '/sessions/原始 @@LOCAL@@/test.jsonl', modelCatalogPath: `${directory}\\models.jsonl`,
      } : {};
      const body = ambientHookTemplate({ ...destination, ...selected }, request, language);
      for (const path of [destination.definitionPath, destination.scriptsDirectory, destination.localData, destination.statusPath,
        destination.referenceDirectory]) {
        assert.ok(body.includes(path), path);
      }
      assert.doesNotMatch(body, /report\.ready|@@POSITION@@|@@QUESTIONS@@/);
      assert.match(body, language === 'zh-CN' ? /新草稿，hook\.json 由你创建/ : /new draft: you create hook\.json/);
      assert.ok(body.startsWith('/ambient hook\n') && body.endsWith(`\n\n${request}`));
      assert.ok(body.includes(currentRunId || 'PI_N_ACTIVE_RUN_ID'));
      assert.doesNotMatch(body, /models\.jsonl|test\.jsonl|PI_N_HOOK_TOKEN|Authorization:/);
      assert.equal(body.includes('"target":"current"'), Boolean(currentRunId));
      assert.doesNotMatch(body, /undefined|wakeEvent|triggerScript|dynamicPrompt|matchFields|targetRunId|thinkingLevels|\/unrelated\/root/);
      for (const text of ['pi:conversation.turn.ended', '"listen":{"stdout":', 'handler', 'PI_N_LOCAL_DATA',
        'PI_N_SOURCE_LOG_BYTES', 'defaultTarget', 'events.md', 'inputs.md', 'targets.md', '"target":{"mode":"direct"}',
        '{{inputs.a}}', '{"wake":false}']) assert.ok(body.includes(text), text);
      if (language === 'zh-CN') {
        for (const [index, file] of files.entries()) {
          const candidate = await render({...destination, ...selected}, request, file);
          assert.ok(candidate.endsWith(`\n\n${request}`));
          assert.ok(candidate.includes(destination.definitionPath));
          assert.ok(candidate.includes(currentRunId || 'PI_N_ACTIVE_RUN_ID'));
          assert.ok(candidate.startsWith(texts[index].split(/\r?\n/)[0]));
          assert.equal(candidate.includes(destination.statusPath), index >= 2);
          assert.equal(candidate.includes('defaultTarget'), index >= 3);
        }
      }
    }
  }
  console.log('Product and frozen candidates: paths, optional context and literal requests verified.');
} finally { await server.close(); }

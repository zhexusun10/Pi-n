// Exercise the product renderer, literal native paths and frozen benchmark inputs.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'vite';
import { render } from './render.mjs';
const files = ['reference.zh.txt', 'workflow.zh.txt', 'refined.zh.txt', 'checked.zh.txt'];
const texts = await Promise.all(files.map(file => readFile(new URL(file, import.meta.url), 'utf8')));
assert.equal(new Set(texts).size, files.length);
const server = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null } });
try {
  const { ambientHookTemplate } = await server.ssrLoadModule('/src/services/ambientHook.ts');
  const directory = String.raw`D:\用户 文件\@@CURRENT@@\$1`;
  const destination = {
    definitionPath: `${directory}\\hook.json`, scriptsDirectory: `${directory}\\scripts`,
    localData: `${directory}\\localData`, statusPath: `${directory}\\hook-status.json`, dataRoot: '/unrelated/root',
  };
  const request = '保留 @@DATA@@、$& 和 {{payload.ref}}';
  for (const language of ['zh-CN', 'en-US']) {
    for (const currentRunId of [undefined, 'run-42']) {
      const selected = currentRunId ? {
        currentRunId, sourceLogPath: '/sessions/原始 @@LOCAL@@/test.jsonl', modelCatalogPath: `${directory}\\models.jsonl`,
      } : {};
      const body = ambientHookTemplate({ ...destination, ...selected }, request, language);
      for (const path of [destination.definitionPath, destination.scriptsDirectory, destination.localData, destination.statusPath,
        selected.sourceLogPath, selected.modelCatalogPath].filter(Boolean)) {
        assert.ok(body.split('\n').some(line => line.endsWith(path)), path);
      }
      assert.ok(body.startsWith('/ambient hook\n') && body.endsWith(`\n\n${request}`));
      assert.ok(body.includes(currentRunId || 'PI_N_ACTIVE_RUN_ID'));
      assert.equal(body.includes('models.jsonl'), Boolean(selected.modelCatalogPath));
      assert.doesNotMatch(body, /undefined|wakeEvent|triggerScript|dynamicPrompt|matchFields|targetRunId|thinkingLevels|\/unrelated\/root/);
      for (const text of ['pi:conversation.turn.ended', 'listen', 'handler', 'PI_N_SOURCE_LOG_BYTES',
        'PI_N_LOCAL_DATA', '{{inputs.', '{{data.', '{"wake":false}', '20 KiB', '50 KiB']) assert.ok(body.includes(text), text);
      if (language === 'zh-CN') {
        for (const [index, file] of files.entries()) {
          const candidate = await render({...destination, ...selected}, request, file);
          assert.ok(candidate.endsWith(`\n\n${request}`));
          assert.ok(candidate.includes(destination.definitionPath));
          assert.ok(candidate.includes(currentRunId || 'PI_N_ACTIVE_RUN_ID'));
          assert.ok(candidate.startsWith(texts[index].split(/\r?\n/)[0]));
          assert.equal(candidate.includes(destination.statusPath), index >= 2);
          assert.equal(candidate.includes('defaultTarget'), file === 'checked.zh.txt');
          if (file === 'checked.zh.txt') assert.equal(`/ambient hook\n${candidate}`, body);
        }
      }
    }
  }
  console.log('Product and frozen candidates: paths, optional context and literal requests verified.');
} finally { await server.close(); }

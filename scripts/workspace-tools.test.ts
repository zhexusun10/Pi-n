import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdtempSync, mkdirSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { execFileSync } from 'node:child_process';
import { workspacePathMapper } from '../engine/workspace-tools.ts';
import { registerToolFileEvidence } from '../engine/tool-file-evidence.ts';
import type { ExtensionAPI } from '../engine/pi-compat.ts';
import { createWorkspacePaths } from '../engine/workspace-paths.mjs';
import { isCaseInsensitive } from '../engine/path-identity.mjs';

test('Direct tool evidence waits for boundary acknowledgements', async () => {
  const hooks = new Map<string, (...args: any[]) => Promise<void>>();
  const keys = ['PI_N_MODE', 'PI_N_EXECUTION_KIND'] as const;
  const previous = keys.map(key => process.env[key]);
  try {
    process.env.PI_N_MODE = 'node';
    process.env.PI_N_EXECUTION_KIND = 'source';
    registerToolFileEvidence({ on: hooks.set.bind(hooks) } as unknown as ExtensionAPI);
  } finally {
    keys.forEach((key, index) => {
      if (previous[index] === undefined) delete process.env[key];
      else process.env[key] = previous[index];
    });
  }
  const requests: { phase: string; args?: unknown }[] = [];
  let acknowledge: (ok: boolean) => void = () => {};
  const ctx = { mode: 'rpc', ui: { confirm: (_title: string, message: string) => {
    requests.push(JSON.parse(message));
    return new Promise<boolean>(resolve => { acknowledge = resolve; });
  } } };
  const call = { toolName: 'write', toolCallId: 'call', input: { path: 'notes.txt', content: 'private body' } };
  let ready = false;
  const before = hooks.get('tool_call')!(call, ctx).then(() => { ready = true; });
  assert.equal(ready, false);
  assert.deepEqual(requests[0].args, { path: 'notes.txt' });
  acknowledge(true);
  await before;
  const after = hooks.get('tool_result')!(call, ctx);
  assert.deepEqual(requests.map(request => request.phase), ['begin', 'finish']);
  acknowledge(true);
  await after;
});

test('file tools map source aliases, file URLs and case/Unicode variants', () => {
  const root = mkdtempSync(join(tmpdir(), 'pi-n-tool-paths-'));
  try {
    const source = join(root, 'SourceCase');
    const workspace = join(root, 'WorkspaceCase');
    mkdirSync(source);
    mkdirSync(workspace);
    const map = workspacePathMapper(workspace, source);
    assert.equal(map(join(source, 'marker')), join(workspace, 'marker'));
    assert.equal(map(pathToFileURL(join(source, 'marker')).href), join(workspace, 'marker'));
    if (process.platform === 'win32' && /^[A-Za-z]:\\/.test(source)) {
      const msys = `/${source[0].toLowerCase()}${source.slice(2).replaceAll('\\', '/')}`;
      assert.equal(map(`${msys}/marker`), join(workspace, 'marker'));
    }
    if (process.platform === 'win32' || isCaseInsensitive(workspace)) {
      assert.equal(isCaseInsensitive(workspace), true);
      assert.equal(map(join(source.toLowerCase(), 'marker')), join(workspace, 'marker'));
    } else if (process.platform === 'darwin') {
      assert.equal(map(join(source.toLowerCase(), 'marker')), join(source.toLowerCase(), 'marker'));
    }
    const unicodeSource = join(root, 'caf\u00e9');
    const unicodeWorkspace = join(root, 'ws\u00e9');
    mkdirSync(unicodeSource);
    mkdirSync(unicodeWorkspace);
    const unicodeMapped = workspacePathMapper(unicodeWorkspace, unicodeSource)(
      join(unicodeSource.normalize('NFD'), 'marker'),
    );
    if (process.platform === 'darwin') {
      // APFS resolves NFC/NFD to the same file.
      assert.equal(unicodeMapped, join(unicodeWorkspace, 'marker'));
    } else {
      // Linux and Windows keep distinct byte/code-unit names.
      assert.equal(unicodeMapped, join(unicodeSource.normalize('NFD'), 'marker'));
    }
    assert.equal(map(join(root, 'outside', 'marker')), join(root, 'outside', 'marker'));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('file tools convert registered Git Bash mounts such as /tmp', { skip: process.platform !== 'win32' }, () => {
  const root = mkdtempSync(join(tmpdir(), 'pi-n-tool-msys-'));
  try {
    const source = join(root, 'source');
    const workspace = join(root, 'workspace');
    const external = join(root, 'external');
    mkdirSync(source);
    mkdirSync(workspace);
    mkdirSync(external);
    createWorkspacePaths(workspace, source);
    const gitRoot = execFileSync('git', ['--exec-path'], { encoding: 'utf8' }).trim();
    const cygpath = join(gitRoot, '../../../usr/bin/cygpath.exe');
    const msysSource = execFileSync(cygpath, ['-u', source], { encoding: 'utf8' }).trim();
    const msysExternal = execFileSync(cygpath, ['-u', external], { encoding: 'utf8' }).trim();
    const map = workspacePathMapper(workspace, source);
    assert.equal(map(`${msysSource}/marker`), join(workspace, 'marker'));
    assert.equal(map(`${msysExternal}/data.csv`), join(external, 'data.csv'));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('file tools preserve suffix case and honor sourceCaseInsensitive independently', () => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), 'pi-n-tool-suffix-')));
  try {
    const source = join(root, 'SourceRoot');
    const workspace = join(root, 'WorkspaceRoot');
    mkdirSync(source);
    mkdirSync(workspace);
    const insensitive = workspacePathMapper(workspace, source, source, {
      workspaceCaseInsensitive: true,
      sourceCaseInsensitive: true,
    });
    assert.equal(
      insensitive(join(root, 'sourceroot', 'NestedDir', 'MyClass.ts')),
      join(workspace, 'NestedDir', 'MyClass.ts'),
    );
    const sensitiveSource = workspacePathMapper(workspace, source, source, {
      workspaceCaseInsensitive: true,
      sourceCaseInsensitive: false,
    });
    const mismatched = join(root, 'sourceroot', 'NestedDir', 'MyClass.ts');
    assert.equal(sensitiveSource(mismatched), mismatched);
    assert.equal(
      sensitiveSource(join(root, 'workspaceroot', 'NestedDir', 'MyClass.ts')),
      join(workspace, 'NestedDir', 'MyClass.ts'),
    );
    assert.throws(() => sensitiveSource(null as any), /Invalid file path/);
    assert.throws(() => sensitiveSource(123 as any), /Invalid file path/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

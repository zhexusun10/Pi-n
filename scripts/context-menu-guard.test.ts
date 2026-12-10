import assert from 'node:assert/strict';
import { test } from 'node:test';
import { installDesktopContextMenuGuard } from '../src/services/contextMenuGuard.ts';

type Listener = (event: unknown) => void;

function fakeWindow() {
  const listeners = new Map<string, { fn: Listener; capture: unknown }>();
  return {
    listeners,
    target: {
      addEventListener(type: string, fn: Listener, capture?: unknown) { listeners.set(type, { fn, capture }); },
      removeEventListener(type: string) { listeners.delete(type); },
    } as unknown as Window,
  };
}

async function withDesktop<T>(desktop: boolean, fn: () => T) {
  const host = globalThis as Record<string, unknown>;
  const previous = host.isTauri;
  if (desktop) host.isTauri = true; else delete host.isTauri;
  try { return await fn(); } finally {
    if (previous === undefined) delete host.isTauri; else host.isTauri = previous;
  }
}

test('desktop context menu guard suppresses the webview menu outside editable fields', async () => {
  await withDesktop(false, () => {
    const { listeners, target } = fakeWindow();
    installDesktopContextMenuGuard(target)();
    assert.equal(listeners.size, 0);
  });
  await withDesktop(true, () => {
    const { listeners, target } = fakeWindow();
    const cleanup = installDesktopContextMenuGuard(target);
    const entry = listeners.get('contextmenu');
    assert.ok(entry);
    assert.equal(entry.capture, true);
    let prevented = false;
    entry.fn({ target: {}, preventDefault: () => { prevented = true; } });
    assert.equal(prevented, true);
    cleanup();
    assert.equal(listeners.size, 0);
  });
});

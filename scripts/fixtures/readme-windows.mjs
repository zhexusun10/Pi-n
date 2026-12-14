import assert from 'node:assert/strict';

// Use one Windows shell and scale for the demo scenes and the recorded usage
// comparison. The latter supplies its own history, never the demo responses.
export async function createWindowsContext(browser, lang, terminalOutput = '') {
  const context = await browser.newContext({
    viewport: { width: 1728, height: 972 },
    deviceScaleFactor: 1.5,
    locale: lang === 'zh-CN' ? 'zh-CN' : 'en-US',
    reducedMotion: 'reduce',
    colorScheme: 'light',
  });
  await context.addInitScript(({ lang, output }) => {
    Object.defineProperties(navigator, {
      platform: { value: 'Win32', configurable: true },
      userAgentData: { value: { platform: 'Windows' }, configurable: true },
    });
    localStorage.setItem('pi_n_language_v1', lang);
    const callbacks = new Map();
    const listeners = new Map();
    let nextId = 1;
    window.isTauri = true;
    window.__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: 'main' },
        currentWebview: { label: 'main', windowLabel: 'main' },
      },
      transformCallback(callback) {
        const id = nextId++;
        callbacks.set(id, callback);
        return id;
      },
      async invoke(cmd, args = {}) {
        switch (cmd) {
          case 'backend_url': return window.location.origin;
          case 'plugin:window|is_fullscreen':
          case 'plugin:window|is_maximized':
          case 'plugin:autostart|is_enabled': return false;
          case 'plugin:event|listen': {
            const id = nextId++;
            listeners.set(id, args);
            return id;
          }
          case 'plugin:event|unlisten':
            listeners.delete(args.eventId);
            return null;
          case 'terminal_create': {
            const sessionId = 'demo-pty-1';
            setTimeout(() => {
              for (const [id, { event, handler }] of listeners) {
                if (event === 'pi-n://terminal-output') {
                  callbacks.get(handler)?.({ event, id, payload: { sessionId, data: output } });
                }
              }
            }, 120);
            return { sessionId, shell: 'pwsh', cwd: args.workspacePath, ptyBackend: 'conpty' };
          }
          default: return null;
        }
      },
    };
  }, { lang, output: Buffer.from(terminalOutput).toString('base64') });
  return context;
}

export async function windowsFrameOptions(page) {
  const shell = page.locator('.app-shell.is-tauri-windows');
  await shell.waitFor();
  const caption = page.locator('.desktop-titlebar.is-windows [data-window-action]');
  await caption.first().waitFor();
  assert.deepEqual(await caption.evaluateAll(items => items.map(item => item.dataset.windowAction)),
    ['minimize', 'toggle-maximize', 'close'], 'capture the app’s Windows titlebar');
  // Playwright captures the WebView, not the DWM frame. Clip in CSS pixels so
  // the device scale applies exactly once. Never apply this to a detail crop.
  const radius = await shell.evaluate(el => getComputedStyle(el).getPropertyValue('--window-radius').trim());
  assert.ok(radius, 'the Windows shell must define its corner radius');
  return {
    omitBackground: true,
    style: `html, body { background: transparent !important; } body { clip-path: inset(0 round ${radius}); }`,
  };
}

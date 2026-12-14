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

// Light Mica sampled across the blank drag strip of a focused Pi^n window
// (DWMSBT_MAINWINDOW), 16 evenly spaced columns at y=4 and 27 CSS px. Store
// only the colors, never desktop pixels or paths, so headless builds match.
const micaSamples = [
  ['#EEF4F8', '#EFF4F7', '#F0F4F5', '#F0F4F3', '#F1F4F3', '#F0F4F4', '#F0F4F5', '#F0F4F4',
   '#F0F4F3', '#F1F4F1', '#F2F4EF', '#F3F4EE', '#F4F3ED', '#F4F3EE', '#F3F4F0', '#F2F3F2'],
  ['#EFF4F6', '#F0F4F4', '#F1F4F3', '#F1F4F2', '#F1F4F1', '#F1F4F2', '#F0F4F3', '#F0F4F3',
   '#F1F4F2', '#F2F4F0', '#F3F4EE', '#F4F4EC', '#F5F3EC', '#F4F4ED', '#F3F3EF', '#F2F3F1'],
];

export async function createWindowsCapture(page) {
  const shell = page.locator('.app-shell.is-tauri-windows');
  await shell.waitFor();
  const caption = page.locator('.desktop-titlebar.is-windows [data-window-action]');
  await caption.first().waitFor();
  assert.deepEqual(await caption.evaluateAll(items => items.map(item => item.dataset.windowAction)),
    ['minimize', 'toggle-maximize', 'close'], 'capture the app’s Windows titlebar');
  // Use the same transparent titlebar and dark controls as the native shell.
  // Playwright captures the WebView without the material underneath it.
  const frame = await shell.evaluate(el => {
    document.documentElement.setAttribute('data-windows-titlebar-mica', '');
    const titlebar = document.querySelector('.desktop-titlebar.is-windows');
    return {
      radius: parseFloat(getComputedStyle(el).getPropertyValue('--window-radius')),
      titleHeight: titlebar.getBoundingClientRect().height,
    };
  });
  assert.ok(frame.radius > 0 && frame.titleHeight > 0, 'expected window corners and a visible caption');

  return async ({ target = page, clip } = {}) => {
    const fullWindow = target === page && !clip;
    const radius = target === page ? frame.radius : await target.evaluate(el => parseFloat(getComputedStyle(el).borderRadius));
    const png = await target.screenshot({ animations: 'disabled', omitBackground: true, clip });
    const framed = await page.evaluate(framePng, {
      source: png.toString('base64'), radius, titleHeight: frame.titleHeight,
      mica: fullWindow ? micaSamples : null,
    });
    return Buffer.from(framed, 'base64');
  };
}

// Render outside the app DOM. Keep every captured pixel at its original scale;
// the transparent surround has the same 16:9 proportions as a full window.
async function framePng({ source, radius, titleHeight, mica }) {
  const image = new Image();
  image.src = `data:image/png;base64,${source}`;
  await image.decode();
  const { naturalWidth: width, naturalHeight: height } = image;
  const dpr = window.devicePixelRatio;
  const x = Math.round((mica ? 32 : 16) * dpr);
  const y = Math.round((mica ? 18 : 16) * dpr);
  const canvas = document.createElement('canvas');
  canvas.width = width + 2 * x;
  canvas.height = height + 2 * y;
  const ctx = canvas.getContext('2d');
  ctx.roundRect(x, y, width, height, radius * dpr);
  ctx.save();
  ctx.fillStyle = '#fff';
  ctx.shadowColor = 'rgba(16, 20, 26, 0.16)';
  ctx.shadowBlur = 10 * dpr;
  ctx.shadowOffsetY = 2 * dpr;
  ctx.fill();
  ctx.restore();

  ctx.save();
  ctx.clip();
  if (mica) {
    const strip = document.createElement('canvas');
    strip.width = mica[0].length;
    strip.height = mica.length;
    const paint = strip.getContext('2d');
    mica.forEach((row, j) => row.forEach((color, i) => {
      paint.fillStyle = color;
      paint.fillRect(i, j, 1, 1);
    }));
    // Bring out the wallpaper tint at GitHub's smaller display size, without
    // filtering the window controls, text or workspace.
    ctx.filter = 'saturate(1.6) brightness(0.99)';
    ctx.drawImage(strip, x, y, width, Math.round(titleHeight * dpr));
    ctx.filter = 'none';
  }
  ctx.drawImage(image, x, y);
  ctx.restore();
  ctx.strokeStyle = 'rgba(24, 24, 24, 0.22)';
  ctx.lineWidth = dpr;
  ctx.stroke();
  return canvas.toDataURL('image/png').split(',')[1];
}

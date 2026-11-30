import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { createServer } from "vite";
import { connectOrLaunchBrowser } from "./fixtures/ui-browser.mjs";

let server, browser, origin;

before(async () => {
  server = await createServer({
    cacheDir: "node_modules/.vite-card-toggle",
    server: { host: "127.0.0.1", port: 0, strictPort: false, open: false, hmr: false, watch: null },
    plugins: [{
      name: "card-toggle-fixture",
      configureServer(viteServer) {
        viteServer.middlewares.use(async (req, res, next) => {
          if (req.url?.startsWith("/__changes")) {
            res.setHeader("Content-Type", "text/html");
            res.end(await viteServer.transformIndexHtml(
              req.url,
              '<html><body style="margin:0"><div id="root"></div><script type="module" src="/scripts/fixtures/workspace-changes.tsx"></script></body></html>',
            ));
            return;
          }
          return next();
        });
      },
    }],
  });
  await server.listen();
  origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await connectOrLaunchBrowser();
});

after(async () => {
  await browser?.close();
  server?.httpServer?.closeAllConnections?.();
  await server?.close();
});

async function fixture(height = 760) {
  const context = await browser.newContext({ viewport: { width: 1280, height }, reducedMotion: "no-preference" });
  await context.addInitScript(() => {
    localStorage.setItem("pi_n_language_v1", "en");
    localStorage.setItem("pi_n_collapse_cards_v1", "1");
  });
  await context.route("**/api/*", route => route.fulfill({ json: { result: {} } }));
  const page = await context.newPage();
  await page.goto(`${origin}/__changes?mode=planner&cards=1`, { waitUntil: "networkidle" });
  await page.locator(".initial-query-scroll.conversation-ready").waitFor();
  return { page, context };
}

for (const reversals of [3, 4]) test(`global card toggles preserve the displayed height when reversed mid-animation (${reversals} reversals)`, async () => {
  const { page, context } = await fixture(reversals === 3 ? 530 : 760);
  try {
    const samples = await page.evaluate(async reversals => {
      const toggle = document.querySelector('[data-testid="collapse-cards-trigger"]');
      const samples = [];
      toggle.click();
      for (let reversal = 0; reversal < reversals; reversal++) {
        await new Promise(resolve => setTimeout(resolve, 100));
        const tracks = [...document.querySelectorAll('.activity-summary-body-track')];
        const before = tracks.map(track => ({ height: track.getBoundingClientRect().height, opacity: Number(getComputedStyle(track).opacity) }));
        const reply = document.querySelector('[data-transcript-id="p-text-1"]');
        const top = reply.getBoundingClientRect().top;
        for (const type of ["pointerdown", "pointerup"]) toggle.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerType: "mouse" }));
        toggle.click();
        await new Promise(requestAnimationFrame);
        const textShift = reply.getBoundingClientRect().top - top;
        samples.push(...tracks.map((track, index) => ({
          before: before[index], after: { height: track.getBoundingClientRect().height, opacity: Number(getComputedStyle(track).opacity) },
          reversal, textShift,
        })));
      }
      return samples;
    }, reversals);
    assert.ok(samples.length > 0);
    assert.ok(samples.every(s => Math.abs(s.before.height - s.after.height) <= 1 && Math.abs(s.before.opacity - s.after.opacity) <= 0.02), JSON.stringify(samples));
    assert.ok(samples.every(s => Math.abs(s.textShift) <= 1), JSON.stringify(samples));
    await page.waitForFunction(() => !document.querySelector('.activity-summary-row[data-transition]'));
    assert.equal(await page.getByTestId("collapse-cards-trigger").getAttribute("aria-pressed"), String(reversals % 2 === 1));
    assert.equal(await page.getByTestId("activity-summary-row").count(), reversals % 2 === 1 ? 2 : 0);
  } finally { await context.close(); }
});

test("replies do not reverse direction when a global card toggle crosses the scroll threshold", async () => {
  const { page, context } = await fixture(530);
  try {
    const scroller = page.locator(".initial-query-scroll");
    const overflows = () => scroller.evaluate(el => el.scrollHeight > el.clientHeight);
    assert.equal(await overflows(), false);
    for (const expanding of [true, false]) {
      const tops = await page.getByTestId("collapse-cards-trigger").evaluate(async toggle => {
        const reply = document.querySelector('[data-transcript-id="p-text-1"] .chat-message-row');
        const tops = [reply.getBoundingClientRect().top];
        toggle.click();
        const start = performance.now();
        do {
          await new Promise(requestAnimationFrame);
          tops.push(reply.getBoundingClientRect().top);
        } while (performance.now() - start < 550);
        return tops;
      });
      assert.equal(await overflows(), expanding);
      const direction = Math.sign(tops.at(-1) - tops[0]);
      assert.ok(tops.slice(1).every((top, i) => (top - tops[i]) * direction >= -1), JSON.stringify(tops));
      assert.ok(Math.min(...tops) >= Math.min(tops[0], tops.at(-1)) - 1 &&
        Math.max(...tops) <= Math.max(tops[0], tops.at(-1)) + 1, JSON.stringify(tops));
    }
  } finally { await context.close(); }
});

test("streaming updates do not move the footer during global card expansion and collapse", async () => {
  const { page, context } = await fixture();
  try {
    await page.evaluate(() => window.changesAudit.setPlannerItems(Array.from({ length: 40 }, (_, i) => ([{
      id: `tool_${i}`, type: "tool_call", toolName: "bash", args: { command: `echo ${i}` }, result: "ok", status: "success",
    }, { id: `text_${i}`, type: "text", role: "assistant", content: `Step ${i}: This reply keeps the conversation taller than the viewport.`, status: "success" }])).flat()));
    await page.waitForTimeout(150);
    for (let i = 0; i < 2; i++) {
      const samples = await page.getByTestId("collapse-cards-trigger").evaluate(async toggle => {
        const tops = [];
        let frame = 0;
        toggle.click();
        const start = performance.now();
        do {
          await new Promise(requestAnimationFrame);
          tops.push(toggle.getBoundingClientRect().top);
          if (++frame % 3 === 0 && performance.now() - start < 320) {
            window.changesAudit.setPlannerItems(previous => [...previous, {
              id: `live_${performance.now()}`, type: "text", role: "assistant", status: "running", content: "A streamed update arrives during the card transition.",
            }]);
          }
        } while (performance.now() - start < 650);
        return tops;
      });
      
      assert.ok(Math.max(...samples) - Math.min(...samples) <= 2, JSON.stringify(samples));
    }
  } finally { await context.close(); }
});

test("a summary strip stays anchored while its live cards change and the toggle is reversed", async () => {
  const { page, context } = await fixture();
  try {
    await page.evaluate(() => window.changesAudit.setPlannerItems(Array.from({ length: 30 }, (_, i) => ([{
      id: `tool_${i}`, type: "tool_call", toolName: "bash", args: { command: `echo ${i}` }, result: "ok", status: "success",
    }, { id: `think_${i}`, type: "thinking", role: "assistant", content: "Initial reasoning.\n\n".repeat(4), status: "running" }, { id: `text_${i}`, type: "text", role: "assistant", content: `Step ${i}: A reply separating the summary strips.`, status: "success" }])).flat()));
    await page.waitForTimeout(200);
    const samples = await page.evaluate(async () => {
      const scroll = document.querySelector('.initial-query-scroll');
      const bounds = scroll.getBoundingClientRect();
      const trigger = [...scroll.querySelectorAll('[data-testid="activity-summary-trigger"]')].find(el => {
        const rect = el.getBoundingClientRect();
        return rect.top > bounds.top + 80 && rect.bottom < bounds.bottom - 180;
      });
      if (!trigger) throw new Error('No visible summary trigger');
      const tops = [trigger.getBoundingClientRect().top];
      trigger.click();
      const start = performance.now();
      let reversed = false;
      do {
        await new Promise(requestAnimationFrame);
        tops.push(trigger.getBoundingClientRect().top);
        window.changesAudit.setPlannerItems(previous => previous.map(item => item.type === 'thinking' ? { ...item, content: `${item.content}More live reasoning.\n\n` } : item));
        if (!reversed && performance.now() - start > 100) {
          trigger.click();
          reversed = true;
        }
      } while (performance.now() - start < 600);
      return tops;
    });
    assert.ok(Math.max(...samples) - Math.min(...samples) <= 2, JSON.stringify(samples));
  } finally { await context.close(); }
});

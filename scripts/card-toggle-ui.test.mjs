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

async function fixture(height = 760, deviceScaleFactor = 1) {
  const context = await browser.newContext({ viewport: { width: 1280, height }, deviceScaleFactor, reducedMotion: "no-preference" });
  await context.addInitScript(() => {
    localStorage.setItem("pi_n_language_v1", "en");
    localStorage.setItem("pi_n_collapse_cards_v1", "1");
  });
  await context.route("**/api/*", route => route.fulfill({ json: { result: {} } }));
  const page = await context.newPage();
  await page.goto(`${origin}/__changes?mode=planner&cards=1&settled=1`, { waitUntil: "networkidle" });
  await page.locator(".initial-query-scroll.conversation-ready").waitFor();
  return { page, context };
}

test("card interiors and reply text stay aligned at desktop display scaling", async () => {
  const { page, context } = await fixture(535, 1.5);
  try {
    await page.setViewportSize({ width: 1281, height: 535 });
    await page.getByRole("separator").first().press("Enter");
    await page.locator(".graph-pane").waitFor({ state: "detached" });
    await page.clock.install();
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 160));
    const measure = () => page.evaluate(() => {
      const rects = [...document.querySelectorAll(".tool-expand-chevron, .tool-badge, .chat-message-assistant .markdown-content p")].map(element => {
        const range = document.createRange();
        range.selectNodeContents(element);
        const { left, top, right, bottom } = element instanceof SVGElement ? element.getBoundingClientRect() : range.getBoundingClientRect();
        return { left, top, right, bottom };
      });
      const headers = [...document.querySelectorAll(".activity-summary-header-track")];
      const bodies = [...document.querySelectorAll(".activity-summary-body-track")];
      return { rects, finalFrame: headers.length > 0 && headers.every(el => el.getBoundingClientRect().height === 0) };
    });
    // Compare painted glyphs at the same screen coordinates. Matching DOM
    // rectangles alone misses a shift caused by changing raster layers.
    const capture = async rects => {
      const images = [];
      for (const { left, top, right, bottom } of rects) images.push(await page.screenshot({ clip: {
        x: Math.floor(left) - 1, y: Math.floor(top) - 1,
        width: Math.ceil(right) - Math.floor(left) + 2, height: Math.ceil(bottom) - Math.floor(top) + 2,
      } }));
      return images;
    };
    await page.getByTestId("collapse-cards-trigger").evaluate(toggle => toggle.click());
    let frame, before;
    const positions = [];
    for (let i = 0; i < 35; i++) {
      await page.clock.runFor(16);
      const next = await measure();
      if (next.rects.length === 0) break;
      frame = next;
      positions.push(frame.rects.map(rect => rect.left));
      if (frame.finalFrame) before = await capture(frame.rects);
    }
    assert.ok(before, "capture the final track frame before the normal transcript mounts");
    assert.equal(frame.rects.length, 10, "four tool icons and labels, two replies");
    await page.clock.runFor(180);
    const settled = await measure();
    assert.equal(settled.finalFrame, false);
    assert.deepEqual(frame.rects, settled.rects);
    for (const xs of positions) assert.deepEqual(xs, settled.rects.map(rect => rect.left));
    const after = await capture(settled.rects);
    assert.ok(before.every((image, index) => image.equals(after[index])), "card interiors and replies must paint at identical pixels across the handoff");
  } finally { await context.close(); }
});

test("summary label and icon paint in place during both footer toggles at fractional DPI", async () => {
  const { page, context } = await fixture(900, 1.25);
  try {
    await page.setViewportSize({ width: 1281, height: 900 });
    await page.getByRole("separator").first().press("Enter");
    await page.locator(".graph-pane").waitFor({ state: "detached" });
    await page.clock.install();
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 400));
    const header = page.getByTestId("activity-summary-trigger").first();
    const { x, y } = await header.boundingBox();
    const label = await header.locator(".activity-summary-text").boundingBox();
    // Compare the label and activity icon where the track remains visible.
    // Exclude the disclosure chevron's fractional-DPI SVG edge rasterization.
    const clip = { x: Math.floor(x), y: Math.ceil(y + 7), width: Math.floor(label.x + label.width - x), height: 6 };
    const settled = await page.screenshot({ clip });
    for (const expanding of [true, false]) {
      await page.getByTestId("collapse-cards-trigger").evaluate(button => button.click());
      const track = page.locator(".activity-summary-header-track").first();
      for (let i = 0; i < 30; i++) {
        await page.clock.runFor(16);
        const height = (await track.boundingBox())?.height;
        if (height >= 15 && height <= 23) break;
        assert.ok(i < 29, "sample a partially clipped header");
      }
      assert.ok(settled.equals(await page.screenshot({ clip })), `summary ink shifted during ${expanding ? "expand" : "collapse"}`);
      await page.clock.runFor(400);
    }
  } finally { await context.close(); }
});

test("the last visible cards hold their position through the end of a virtualized expansion", async () => {
  const { page, context } = await fixture(754, 1.5);
  try {
    await page.evaluate(() => window.changesAudit.setPlannerItems(Array.from({ length: 84 }, (_, i) => ({
      id: `tool_${i}`, type: "tool_call", toolName: "bash", args: { command: `echo ${i}` }, result: "ok", status: "success",
    }))));
    await page.clock.install();
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 200));
    await page.getByTestId("collapse-cards-trigger").evaluate(button => button.click());
    const frames = [];
    for (let f = 0; f < 40; f++) {
      await page.clock.runFor(16);
      frames.push(await page.evaluate(() => {
        const track = document.querySelector(".activity-summary-header-track");
        const cards = [...document.querySelectorAll(".tool-call-card")].slice(-3);
        return { phase: track ? track.getBoundingClientRect().height : "idle", tops: cards.map(card => card.getBoundingClientRect().top) };
      }));
    }
    const lastAnimated = frames.findLastIndex(frame => frame.phase === 0);
    assert.ok(lastAnimated >= 0 && frames.at(-1).phase === "idle");
    const { tops } = frames[lastAnimated];
    assert.equal(tops.length, 3);
    for (const frame of frames.slice(lastAnimated + 1)) assert.deepEqual(frame.tops, tops);
  } finally { await context.close(); }
});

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
    assert.ok(samples.every(s => s.before.height === s.after.height && Math.abs(s.before.opacity - s.after.opacity) <= 0.02), JSON.stringify(samples));
    assert.ok(samples.every(s => s.textShift === 0), JSON.stringify(samples));
    await page.waitForFunction(() => !document.querySelector('.activity-summary-row[data-transition]'));
    assert.equal(await page.getByTestId("collapse-cards-trigger").getAttribute("aria-pressed"), String(reversals % 2 === 1));
    assert.equal(await page.getByTestId("activity-summary-row").count(), reversals % 2 === 1 ? 2 : 0);
  } finally { await context.close(); }
});

test("replies do not reverse direction when a global card toggle crosses the scroll threshold", async () => {
  const { page, context } = await fixture(530, 1.5);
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
      assert.ok(tops.slice(1).every((top, i) => (top - tops[i]) * direction >= 0), JSON.stringify(tops));
      assert.ok(Math.min(...tops) >= Math.min(tops[0], tops.at(-1)) &&
        Math.max(...tops) <= Math.max(tops[0], tops.at(-1)), JSON.stringify(tops));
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
        const tops = [toggle.getBoundingClientRect().top];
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
      assert.ok(samples.every(top => top === samples[0]), JSON.stringify(samples));
    }
  } finally { await context.close(); }
});

test("the global cards toggle animates through the text-summary-streaming-text layout", async () => {
  const { page, context } = await fixture(660, 1.25);
  try {
    await page.evaluate(() => window.changesAudit.setPlannerItems([
      { id: "text_upper", type: "text", role: "assistant", content: `Reply above the activity strip. ${"Preserve this visible context. ".repeat(12)}`, status: "success" },
      { id: "tool_middle_1", type: "tool_call", toolName: "bash", args: { command: "echo first" }, result: "first result\\n".repeat(15), status: "success" },
      { id: "tool_middle_2", type: "tool_call", toolName: "bash", args: { command: "echo second" }, result: "second result\\n".repeat(15), status: "success" },
      { id: "text_lower", type: "text", role: "assistant", content: "Streaming final reply below the activity strip.", status: "running" },
    ]));
    await page.locator('[data-transcript-id="text_lower"]').waitFor();
    const toggle = page.getByTestId("collapse-cards-trigger");
    for (const collapsed of [false, true]) {
      const samples = await toggle.evaluate(async toggle => {
        const upper = document.querySelector('[data-transcript-id="text_upper"]');
        const lower = document.querySelector('[data-transcript-id="text_lower"]');
        const frames = [];
        toggle.click();
        const start = performance.now();
        do {
          await new Promise(requestAnimationFrame);
          frames.push({
            upper: upper.getBoundingClientRect().top,
            lower: lower.getBoundingClientRect().top,
            transitioning: Boolean(document.querySelector('.activity-summary-row[data-transition]')),
          });
        } while (performance.now() - start < 420);
        return frames;
      });
      assert.ok(samples.some(frame => frame.transitioning), "streaming output must keep the card transition visible");
      for (const key of ["upper", "lower"]) {
        const positions = samples.map(frame => frame[key]);
        const direction = Math.sign(positions.at(-1) - positions[0]);
        assert.ok(positions.slice(1).every((position, index) => direction
          ? (position - positions[index]) * direction >= 0
          : position === positions[index]), `${key} moved in both directions: ${JSON.stringify(positions)}`);
      }
      await page.waitForFunction(expected => document.querySelector('[data-testid="collapse-cards-trigger"]')
        ?.getAttribute("aria-pressed") === String(expected), collapsed);
      assert.equal(await page.locator('[data-transcript-id="text_upper"]').count(), 1);
      assert.equal(await page.locator('[data-transcript-id="text_lower"]').count(), 1);
      if (collapsed) assert.equal(await page.getByTestId("activity-summary-row").count(), 1);
      else assert.equal(await page.getByTestId("activity-summary-row").count(), 0);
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

test("expanded card shadows paint before the transition hands off to ordinary rows", async () => {
  const { page, context } = await fixture(900, 1.25);
  try {
    await page.clock.install();
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 200));
    await page.getByTestId("collapse-cards-trigger").evaluate(button => button.click());
    for (let i = 0; i < 35; i++) {
      await page.clock.runFor(16);
      if (await page.locator(".activity-summary-body-track").last().evaluate(el => el.getBoundingClientRect().height === el.firstElementChild.getBoundingClientRect().height)) break;
      assert.ok(i < 34, "reach the final animation frame");
    }
    const rect = await page.locator(".tool-call-card").last().boundingBox();
    const animatedBoxes = await page.locator(".tool-call-card").evaluateAll(cards => cards.slice(-4).map(card => {
      const box = card.getBoundingClientRect();
      return { top: box.top, bottom: box.bottom };
    }));
    const clip = { x: Math.ceil(rect.x + 20), y: Math.ceil(rect.y + rect.height), width: 100, height: 8 };
    const animated = await page.screenshot({ clip });
    await page.clock.runFor(180);
    const settled = await page.screenshot({ clip });
    const settledBoxes = await page.locator(".tool-call-card").evaluateAll(cards => cards.slice(-4).map(card => {
      const box = card.getBoundingClientRect();
      return { top: box.top, bottom: box.bottom };
    }));
    assert.deepEqual(settledBoxes, animatedBoxes, "expanded cards must keep their final painted positions at handoff");
    assert.ok(animated.equals(settled), "the last card's bottom shadow must not pop in after expansion");
  } finally { await context.close(); }
});

test("text above activity summaries moves monotonically during footer toggles", async () => {
  const { page, context } = await fixture(660, 1.25);
  try {
    await page.evaluate(() => window.changesAudit.setPlannerItems([
      { id: "text_upper", type: "text", role: "assistant", content: "Visible context above the summary. ".repeat(12), status: "success" },
      ...Array.from({ length: 4 }, (_, i) => ({ id: `tool_middle_${i}`, type: "tool_call", toolName: "bash", args: { command: `echo ${i}` }, result: "ok", status: "success" })),
      { id: "text_lower", type: "text", role: "assistant", content: "Final reply below the summary.", status: "success" },
    ]));
    await page.locator('[data-transcript-id="text_lower"]').waitFor();
    await page.clock.install();
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 200));
    for (const height of [900, 660, 530]) {
      await page.setViewportSize({ width: 1280, height });
      await page.clock.runFor(200);
      for (const expanding of [true, false]) {
        await page.getByTestId("collapse-cards-trigger").evaluate(button => button.click());
        const positions = [];
        const ink = [];
        for (let i = 0; i < 40; i++) {
          await page.clock.runFor(16);
          if (height === 900 && i % 4 === 0) {
            const rect = await page.locator('[data-transcript-id="text_upper"]').boundingBox();
            ink.push(await page.screenshot({ clip: { x: Math.ceil(rect.x + 15), y: Math.ceil(rect.y + 5), width: 300, height: 10 } }));
          }
          positions.push(await page.locator('[data-transcript-id="text_upper"]').evaluate(el => el.getBoundingClientRect().top));
        }
        assert.ok(ink.every(image => image.equals(ink[0])), `upper text ink moved: ${expanding}`);
        const direction = Math.sign(positions.at(-1) - positions[0]);
        assert.ok(positions.slice(1).every((top, i) => direction === 0 ? top === positions[i] : (top - positions[i]) * direction >= 0), JSON.stringify({ height, expanding, positions }));
      }
    }
  } finally { await context.close(); }
});

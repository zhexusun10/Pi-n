import assert from "node:assert/strict";
import test, { before, after } from "node:test";
import { createServer } from "vite";
import { connectOrLaunchBrowser } from "./fixtures/ui-browser.mjs";

let server, browser, origin;
const fullLog = Array.from({ length: 30 }, (_, index) => [
  JSON.stringify({ type: "message_end", message: { role: "assistant", content: [
    { type: "thinking", thinking: `Step ${index} thinking` },
    { type: "toolCall", id: `jcall-${index}`, name: "bash", arguments: { command: `git log --all ${index}` } },
  ] } }),
  JSON.stringify({ type: "tool_execution_end", toolCallId: `jcall-${index}`, toolName: "bash", isError: false }),
  JSON.stringify({ type: "message_end", message: { role: "assistant", content: [{ type: "text", text: `Step ${index} answer.\n\nMore detail.` }] } }),
].join("\n")).join("\n") + "\n";

before(async () => {
  server = await createServer({
    cacheDir: "node_modules/.vite-card-global-jitter",
    server: { host: "127.0.0.1", port: 0, strictPort: false, open: false, hmr: false, watch: null },
    plugins: [{ name: "card-global-jitter", configureServer(viteServer) {
      viteServer.middlewares.use(async (req, res, next) => {
        if (req.url?.startsWith("/__changes")) {
          res.setHeader("Content-Type", "text/html");
          res.end(await viteServer.transformIndexHtml(req.url, '<html><body style="margin:0"><div id="root"></div><script type="module" src="/scripts/fixtures/workspace-changes.tsx"></script></body></html>'));
          return;
        }
        next();
      });
    } }],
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

test("repeated global card transition jitter diagnostics", { timeout: 60_000 }, async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 760 }, locale: "en-US", reducedMotion: "no-preference" });
  await context.addInitScript(() => localStorage.setItem("pi_n_collapse_cards_v1", "1"));
  const logBytes = Buffer.from(fullLog);
  await context.route("**/api/*", async route => {
    const command = new URL(route.request().url()).pathname.slice(5);
    const body = route.request().postDataJSON() ?? {};
    if (command === "get_execution_output") {
      await route.fulfill({ json: { result: { runId: body.runId, executionId: body.executionId, content: fullLog, startOffset: 0, nextOffset: logBytes.length, totalBytes: logBytes.length, complete: true, status: "completed" } } });
      return;
    }
    await route.fulfill({ json: { result: {} } });
  });
  const page = await context.newPage();
  await page.goto(`${origin}/__changes?mode=node&settled=1&bytes=${logBytes.length}`, { waitUntil: "domcontentloaded" });
  await page.locator(".initial-query-scroll.conversation-ready").waitFor();
  await page.getByTestId("collapse-cards-trigger").waitFor();
  const all = [];
  for (let round = 0; round < 8; round++) {
    const samples = await page.evaluate(async () => {
      const toggle = document.querySelector('[data-testid="collapse-cards-trigger"]');
      const scroller = toggle?.closest(".initial-query-view")?.querySelector(".initial-query-scroll");
      if (!(toggle instanceof HTMLElement) || !(scroller instanceof HTMLElement)) return [];
      scroller.scrollTop = scroller.scrollHeight;
      await new Promise(resolve => setTimeout(resolve, 80));
      const result = [];
      const start = performance.now();
      const sample = () => {
        const texts = [...scroller.querySelectorAll('[data-transcript-id^="text_"]')];
        const last = texts.at(-1)?.getBoundingClientRect();
        const previous = texts.at(-2)?.getBoundingClientRect();
        const footer = toggle.getBoundingClientRect();
        result.push({
          t: performance.now() - start,
          scrollTop: scroller.scrollTop,
          scrollHeight: scroller.scrollHeight,
          footerTop: footer.top,
          lastBottom: last?.bottom ?? null,
          previousBottom: previous?.bottom ?? null,
          transition: document.querySelector("[data-testid=activity-summary-row]")?.getAttribute("data-transition") ?? null,
          summaryCount: document.querySelectorAll('[data-testid="activity-summary-row"]').length,
        });
        if (performance.now() - start < 520) requestAnimationFrame(sample);
      };
      requestAnimationFrame(sample);
      toggle.click();
      await new Promise(resolve => setTimeout(resolve, 600));
      return result;
    });
    all.push({ round, samples });
  }
  const diagnostics = all.map(({ round, samples }) => {
    const values = samples.filter(s => s.lastBottom !== null);
    const footer = values.map(s => s.footerTop);
    const last = values.map(s => s.lastBottom);
    const scroll = values.map(s => s.scrollTop);
    return {
      round,
      frames: values.length,
      footerSpan: Math.max(...footer) - Math.min(...footer),
      lastSpan: Math.max(...last) - Math.min(...last),
      scrollSpan: Math.max(...scroll) - Math.min(...scroll),
      lastReversals: last.slice(1).filter((value, i) => value > last[i] + 1).length,
      footerReversals: footer.slice(1).filter((value, i) => Math.abs(value - footer[i]) > 1).length,
      tail: values.slice(-4),
    };
  });
  console.log(JSON.stringify(diagnostics));
  await context.close();
  assert.ok(diagnostics.every(item => item.frames > 5));
});

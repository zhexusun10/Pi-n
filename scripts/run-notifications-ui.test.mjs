import assert from "node:assert/strict";
import test, { before, after } from "node:test";
import { createServer } from "vite";
import { connectOrLaunchBrowser } from "./fixtures/ui-browser.mjs";

let server, browser, origin;
before(async () => {
  server = await createServer({ cacheDir: "node_modules/.vite-run-notifications",
    server: { host: "127.0.0.1", port: 0, strictPort: false, open: false, hmr: false, watch: null },
    plugins: [{ name: "run-notifications", configureServer(vite) {
      vite.middlewares.use(async (req, res, next) => {
        if (req.url !== "/__notifications") return next();
        res.setHeader("Content-Type", "text/html");
        res.end(await vite.transformIndexHtml(req.url, '<div id="root"></div><script type="module" src="/scripts/fixtures/run-notifications.tsx"></script>'));
      });
    } }],
  });
  await server.listen(); origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await connectOrLaunchBrowser();
});
after(async () => { await browser?.close(); server?.httpServer?.closeAllConnections?.(); await server?.close(); });

function executionOutput(executionId) {
  const content = JSON.stringify({ type: "message_end", message: { role: "assistant", content: [{ type: "text", text: executionId }] } }) + "\n";
  return { result: { runId: "run", executionId, content, startOffset: 0,
    nextOffset: content.length, totalBytes: content.length, complete: true, status: "completed" } };
}

test("focused desktop completion uses the workspace selected at delivery", { timeout: 15_000 }, async () => {
  const context = await browser.newContext();
  const requested = Promise.withResolvers(), release = Promise.withResolvers();
  try {
    await context.addInitScript(() => {
      document.hasFocus = () => true;
      window.sentNotifications = [];
      window.__TAURI_INTERNALS__ = { invoke: async (command, args) => {
        if (command === "backend_url") return location.origin;
        if (command === "send_desktop_notification") {
          window.sentNotifications.push({ body: args.body, runId: args.runId, isOtherWorkspace: args.isOtherWorkspace });
          return args.isOtherWorkspace;
        }
        throw new Error(`Unexpected command: ${command}`);
      } };
    });
    await context.route("**/api/get_execution_output", async route => {
      const { executionId } = route.request().postDataJSON();
      if (executionId === "first") { requested.resolve(); await release.promise; }
      await route.fulfill({ json: executionOutput(executionId) });
    });
    const page = await context.newPage();
    page.setDefaultTimeout(5_000);
    await page.goto(`${origin}/__notifications`);
    await page.waitForFunction(() => document.querySelector("[data-working]")?.textContent === "true");
    const owner = "C:\\Work\\Pi-n\\";
    await page.evaluate(owner => window.notificationsAudit.commit("first", false, owner), owner);
    await requested.promise;
    // Switch into the run's workspace before the final output is available.
    await page.evaluate(() => window.notificationsAudit.setWorkspace("c:/work/pi-n"));
    await page.locator('[data-workspace="c:/work/pi-n"]').waitFor({ state: "attached" });
    release.resolve();
    await page.waitForFunction(() => window.sentNotifications.length === 1);
    await page.evaluate(() => window.notificationsAudit.setWorkspace("c:/work/other"));
    await page.locator('[data-workspace="c:/work/other"]').waitFor({ state: "attached" });
    await page.evaluate(owner => {
      window.notificationsAudit.commit("second", true, owner);
      window.notificationsAudit.commit("second", false, owner);
    }, owner);
    await page.waitForFunction(() => window.sentNotifications.length === 2);
    assert.deepEqual(await page.evaluate(() => window.sentNotifications), [
      { body: "first", runId: "run", isOtherWorkspace: false },
      { body: "second", runId: "run", isOtherWorkspace: true },
    ]);
  } finally { release.resolve(); await context.close(); }
});

for (const interruption of ["restart", "batched restart", "local restart", "rejected local request", "disable", "delete", "unmount"]) {
  test(`a delayed completion notification is retired on ${interruption}`, { timeout: 15_000 }, async () => {
    const context = await browser.newContext();
    await context.addInitScript(() => {
      document.hasFocus = () => false;
      window.sentNotifications = [];
      window.Notification = class {
        static permission = "granted";
        constructor(_title, options) { window.sentNotifications.push(options.body); }
      };
    });
    const requested = Promise.withResolvers(), release = Promise.withResolvers(), delivered = Promise.withResolvers();
    await context.route("**/api/get_execution_output", async route => {
      const { executionId } = route.request().postDataJSON();
      if (executionId === "first") { requested.resolve(); await release.promise; }
      await route.fulfill({ json: executionOutput(executionId) }).catch(() => {});
      if (executionId === "first") delivered.resolve();
    });
    const page = await context.newPage();
    page.setDefaultTimeout(5_000);
    const errors = [];
    page.on("pageerror", error => errors.push(String(error)));
    try {
      await page.goto(`${origin}/__notifications`);
      await page.waitForFunction(() => document.querySelector("[data-working]")?.textContent === "true");
      await page.evaluate(() => window.notificationsAudit.commit("first", false));
      await requested.promise;
      await page.evaluate(interruption => {
        const audit = window.notificationsAudit;
        if (interruption === "restart") audit.commit("second", true);
        else if (interruption === "batched restart") { audit.commit("second", true); audit.commit("second", false); }
        else if (interruption === "local restart" || interruption === "rejected local request") audit.startLocal();
        else if (interruption === "disable") audit.setEnabled(false);
        else if (interruption === "delete") audit.remove();
        else audit.unmount();
      }, interruption);
      // Allow the effect for the interruption to commit before returning to idle/enabled.
      await page.evaluate(() => new Promise(requestAnimationFrame));
      if (interruption.includes("restart")) {
        if (interruption === "restart") await page.evaluate(() => window.notificationsAudit.commit("second", false));
        if (interruption === "local restart") await page.evaluate(() => window.notificationsAudit.finishLocal());
        await page.waitForFunction(() => window.sentNotifications.includes("second"));
      } else if (interruption === "rejected local request") await page.evaluate(() => window.notificationsAudit.rejectLocal());
      else if (interruption === "disable") await page.evaluate(() => window.notificationsAudit.setEnabled(true));
      release.resolve(); await delivered.promise;
      await page.waitForTimeout(100);
      assert.deepEqual(await page.evaluate(() => window.sentNotifications), interruption.includes("restart") ? ["second"] : []);
      assert.deepEqual(errors, []);
    } finally { release.resolve(); await context.close(); }
  });
}

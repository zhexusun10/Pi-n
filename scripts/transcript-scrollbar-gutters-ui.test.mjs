import assert from "node:assert/strict";
import test from "node:test";
import { registerFrontendAudit } from "./fixtures/frontend-audit-ui.mjs";

const { fixture } = registerFrontendAudit(import.meta.url, { classicScrollbars: true });

test("a growing reasoning card reserves its scrollbar track instead of rewrapping mid-stream", { timeout: 30_000 }, async () => {
  let context;
  try {
    const view = await fixture("thinking", undefined);
    context = view.context;
    const { page, errors } = view;
    await page.evaluate(() => {
      window.audit.append({ type: "message_start", message: { role: "assistant", content: [] } });
      window.audit.append({ type: "message_update", assistantMessageEvent: { type: "thinking_start", contentIndex: 0 } });
      window.audit.append({ type: "message_update", assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: "SHORT_REASONING" } });
    });
    const body = page.locator('[data-thinking-view="live"] .thinking-card-body');
    await body.waitFor();
    await body.getByText("SHORT_REASONING").waitFor();
    const measure = () => body.evaluate(element => ({
      clientWidth: element.clientWidth, offsetWidth: element.offsetWidth,
      scrollable: element.scrollHeight > element.clientHeight + 1,
      gutter: getComputedStyle(element).scrollbarGutter,
    }));
    const short = await measure();
    assert.equal(short.scrollable, false, "the initial card does not need a scrollbar");
    assert.equal(short.gutter, "stable");
    // The reserved gutter is not a scrollbar yet. Clicking it on this short card
    // must not count as a scrollbar gesture and stop the card's own following.
    const bounds = await body.boundingBox();
    await page.mouse.click(bounds.x + bounds.width - 4, bounds.y + 20);
    await page.evaluate(() => window.audit.append({ type: "message_update", assistantMessageEvent: {
      type: "thinking_delta", contentIndex: 0,
      delta: "\n\n" + Array.from({ length: 60 }, (_, index) => `GROWING_REASONING_${index} with enough detail to wrap`).join("\n\n"),
    } }));
    await page.waitForFunction(() => {
      const element = document.querySelector('[data-thinking-view="live"] .thinking-card-body');
      return element && element.scrollHeight > element.clientHeight + 1;
    });
    const tall = await measure();
    assert.equal(tall.scrollable, true, "the grown card scrolls internally");
    assert.equal(tall.clientWidth, short.clientWidth,
      `the scrollbar must not narrow the reasoning: ${JSON.stringify({ short, tall })}`);
    assert.equal(tall.offsetWidth, short.offsetWidth);
    await page.waitForTimeout(100);
    const gap = await body.evaluate(element => element.scrollHeight - element.scrollTop - element.clientHeight);
    assert.ok(gap <= 2, `the card still follows its newest reasoning after the gutter click: ${gap}`);
    assert.deepEqual(errors, []);
  } finally { await context?.close(); }
});

test("symmetric scrollbar gutters do not turn adjacent content into a scrollbar hit", { timeout: 30_000 }, async () => {
  let context;
  try {
    const view = await fixture("latestScroll&layout=live-tool&view=node", undefined);
    context = view.context;
    const { page, errors } = view;
    await page.getByText("Virtualized message 79", { exact: true }).waitFor();
    const scroller = page.locator(".initial-query-scroll");
    await page.waitForFunction(() => document.querySelector(".initial-query-scroll").dataset.transcriptFollowing === "true");
    const geometry = await scroller.evaluate(el => {
      const rect = el.getBoundingClientRect();
      return { left: rect.left, right: rect.right, top: rect.top,
        leftGutter: el.clientLeft, rightGutter: el.offsetWidth - el.clientWidth - el.clientLeft };
    });
    assert.ok(geometry.leftGutter > 0 && geometry.rightGutter > 0, "exercise classic symmetric gutters");
    for (const [area, x, following] of [
      ["mirrored left gutter", geometry.left + geometry.leftGutter / 2, true],
      ["content beside the right gutter", geometry.right - geometry.rightGutter - 1, true],
      ["actual scrollbar", geometry.right - geometry.rightGutter / 2, false],
    ]) {
      await scroller.evaluate((el, { x, y }) => {
        el.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 12, clientX: x, clientY: y }));
      }, { x, y: geometry.top + 40 });
      await page.evaluate(() => new Promise(requestAnimationFrame));
      assert.equal(await scroller.getAttribute("data-transcript-following") === "true", following, area);
      await page.evaluate(() => window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 12 })));
      await page.waitForFunction(() => document.querySelector(".initial-query-scroll").dataset.transcriptFollowing === "true");
    }
    assert.deepEqual(errors, []);
  } finally { await context?.close(); }
});

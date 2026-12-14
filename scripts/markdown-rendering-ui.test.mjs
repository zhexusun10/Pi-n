import assert from "node:assert/strict";
import test from "node:test";
import { registerFrontendAudit, deferred, waitFor } from "./fixtures/frontend-audit-ui.mjs";

const { fixture } = registerFrontendAudit(import.meta.url, { classicScrollbars: true });

test("Markdown cannot execute HTML handlers or reach local APIs in live or replay views", { timeout: 30_000 }, async () => {
  const apiCalls = [];
  const { context, page, errors } = await fixture("markdownCopy", async (_route, command) => {
    apiCalls.push(command);
    return false;
  });
  try {
    for (const streaming of [true, false]) {
      await page.evaluate(streaming => {
        window.audit.xss = 0;
        const handler = "window.audit.xss++;fetch('/api/control',{method:'POST',headers:{'Content-Type':'application/json'},body:'{}'})";
        window.audit.setMarkdown(`<img src="data:image/png;base64,AA==" onerror="${handler}">` +
          `<svg onload="${handler}"></svg><a href="&#x6a;avascript:window.audit.xss++">unsafe link</a>` +
          '<iframe srcdoc="<script>parent.audit.xss++</script>"></iframe>', streaming);
      }, streaming);
      // A non-web href is reduced to its text, so nothing here is navigable.
      await page.getByText("unsafe link", { exact: true }).waitFor();
      await page.getByText("unsafe link", { exact: true }).click();
      await page.waitForTimeout(100);
      assert.equal(await page.evaluate(() => window.audit.xss), 0);
      assert.equal(await page.locator(".markdown-content [onerror], .markdown-content [onload], .markdown-content iframe, .markdown-content svg").count(), 0);
      assert.equal(await page.locator(".markdown-content a").count(), 0);
    }
    assert.deepEqual(apiCalls, []);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown status icons preserve selected text, code and other emoji while streaming", async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    const source = "✅ 🟢🟡🔴 ⚪ ❌ ⚠️ ℹ️ 🙂";
    const statuses = ["✅", "⏸️", "⏸", "▶️", "⏹️", "⏯️", "🔄", "⏳", "⚠️", "🔵", "🟠", "🟣", "🟤", "⚫"];
    const rows = statuses.map(icon => `| ${icon} 状态 |`).join("\n");
    const markdown = `${source}\n\n\`⏸️\`\n\n\`\`\`txt\n🟡\n\`\`\`\n\n| 状态 |\n| --- |\n${rows}`;
    for (const streaming of [true, false]) {
      await page.evaluate(({ markdown, streaming }) => window.audit.setMarkdown(markdown, streaming), { markdown, streaming });
      const root = page.locator(".markdown-content");
      await root.locator("td .markdown-status-icon svg").first().waitFor();
      assert.deepEqual(await root.locator("td .markdown-status-icon").allTextContents(), statuses);
      assert.equal(await root.locator(".markdown-status-icon svg[aria-hidden=true]").count(), 8 + statuses.length);
      assert.equal(await root.locator("code .markdown-status-icon").count(), 0);
      assert.deepEqual(await root.locator("code").allTextContents(), ["⏸️", "🟡\n"]);
      assert.equal(await root.locator("p").first().evaluate(p => {
        const selection = window.getSelection();
        selection.selectAllChildren(p);
        return selection.toString();
      }), source);
    }
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown task checkboxes replace only their own bullets and keep wrapped text aligned", async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    const markdown = "- Parent\n  - [x] Nested\n\n- [ ] **" + "word ".repeat(60) + "end**\n\n1. Ordered";
    await page.evaluate(text => window.audit.setMarkdown(text), markdown);
    await page.locator(".markdown-content li strong").last().waitFor();
    const items = page.locator(".markdown-content li");
    const markers = await items.evaluateAll(nodes => nodes.map(node => getComputedStyle(node).listStyleType));
    assert.deepEqual(markers, ["disc", "none", "none", "decimal"]);
    const boxes = items.locator('input[type="checkbox"]');
    assert.deepEqual(await boxes.evaluateAll(nodes => nodes.map(box => [box.disabled, box.checked])), [[true, true], [true, false]]);
    const box = await boxes.last().boundingBox();
    const lines = await items.locator("strong").evaluate(el => Array.from(el.getClientRects(), rect => rect.x));
    assert.ok(lines.length > 1 && lines.every(x => x === lines[0]));
    assert.ok(box.x + box.width < lines[0]);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown workspace screenshots load through scoped POSTs, survive streaming and release URLs", { timeout: 30_000 }, async () => {
  const calls = [];
  const nextScope = deferred();
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");
  const { context, page, errors } = await fixture("markdownCopy", async (route, command, body) => {
    if (command !== "get_workspace_image") return false;
    calls.push({ ...body, method: route.request().method() });
    if (body.runId === "next-run") await nextScope.promise;
    if (body.path === "missing.png") await route.fulfill({ status: 400, json: { error: "File no longer exists" } });
    else await route.fulfill({ contentType: "image/png", body: png });
    return true;
  });
  try {
    const unexpectedGets = [];
    page.on("request", request => {
      if (request.method() === "GET" && new URL(request.url()).pathname.startsWith("/artifacts/")) unexpectedGets.push(request.url());
    });
    const markdown = '<img src="artifacts/user-preview-current/中文 space/01-main-menu.png" alt="Screenshot" width="1600">\n\n![Missing](missing.png)';
    await page.evaluate(markdown => {
      window.audit.revokedImages = [];
      const revoke = URL.revokeObjectURL.bind(URL);
      URL.revokeObjectURL = url => { window.audit.revokedImages.push(url); revoke(url); };
      window.audit.setImageScope("image-run", "image-execution");
      window.audit.setMarkdown(markdown, true);
    }, markdown);
    await page.waitForFunction(() => document.querySelector('.markdown-content img[src^="blob:"]')?.naturalWidth === 1);
    await page.getByRole("img", { name: "Unable to load image · Missing", exact: true }).waitFor();
    assert.equal(calls.length, 2);
    assert.deepEqual(calls[0], { runId: "image-run", executionId: "image-execution",
      path: "artifacts/user-preview-current/中文 space/01-main-menu.png", method: "POST" });
    const firstUrl = await page.locator('.markdown-content img').getAttribute("src");
    const bounds = await page.locator('.markdown-content img').evaluate(image => ({
      image: image.getBoundingClientRect().width, container: image.parentElement.getBoundingClientRect().width,
    }));
    assert.ok(bounds.image <= bounds.container, "screenshots fit the transcript width");
    for (const streaming of [true, false]) {
      await page.evaluate(({ markdown, streaming }) => window.audit.setMarkdown(markdown + "\n\nMore output.", streaming), { markdown, streaming });
      await page.waitForFunction(() => document.querySelector('.markdown-content img')?.naturalWidth === 1);
      assert.equal(await page.locator('.markdown-content img').getAttribute("src"), firstUrl);
    }
    assert.equal(calls.length, 2, "stream updates reuse mounted image resources");
    await page.evaluate(() => window.audit.setImageScope("next-run", "next-execution"));
    await waitFor(() => calls.some(call => call.runId === "next-run"));
    assert.equal(await page.locator('.markdown-content img[src^="blob:"]').count(), 0, "old scope cannot leak into the next conversation");
    assert.ok((await page.evaluate(() => window.audit.revokedImages)).includes(firstUrl));
    nextScope.resolve();
    await page.waitForFunction(() => document.querySelector('.markdown-content img')?.naturalWidth === 1);
    const nextUrl = await page.locator('.markdown-content img').getAttribute("src");
    assert.notEqual(nextUrl, firstUrl);
    await page.evaluate(() => window.audit.setMarkdownVisible(false));
    await page.waitForFunction(url => window.audit.revokedImages.includes(url), nextUrl);
    assert.deepEqual(unexpectedGets, []);
    assert.deepEqual(errors, []);
  } finally { nextScope.resolve(); await context.close(); }
});

async function trackWorkspaceImageResources(page) {
  await page.evaluate(() => {
    window.audit.createdImages = [];
    window.audit.revokedImages = [];
    window.audit.abortedImagePaths = [];
    const create = URL.createObjectURL.bind(URL);
    const revoke = URL.revokeObjectURL.bind(URL);
    const originalFetch = window.fetch.bind(window);
    URL.createObjectURL = blob => { const url = create(blob); window.audit.createdImages.push(url); return url; };
    URL.revokeObjectURL = url => { window.audit.revokedImages.push(url); revoke(url); };
    window.fetch = (input, init) => {
      if (String(input).endsWith('/api/get_workspace_image')) {
        const { path } = JSON.parse(init.body);
        init.signal?.addEventListener('abort', () => window.audit.abortedImagePaths.push(path), { once: true });
      }
      return originalFetch(input, init);
    };
  });
}

test("Markdown releases removed workspace images while retaining displayed paths across streaming", { timeout: 30_000 }, async () => {
  const calls = [];
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");
  const { context, page, errors } = await fixture("markdownCopy", async (route, command, body) => {
    if (command !== 'get_workspace_image') return false;
    calls.push(body.path);
    await route.fulfill({ contentType: 'image/png', body: png });
    return true;
  });
  try {
    await trackWorkspaceImageResources(page);
    await page.evaluate(() => {
      window.audit.setImageScope('resource-run', 'resource-execution');
      window.audit.setMarkdown('![Keep](keep.png)\n\n![Duplicate](keep.png)\n\n![Remove](remove.png)', true);
    });
    await page.waitForFunction(() => [...document.querySelectorAll('.markdown-content img')].filter(image => image.naturalWidth === 1).length === 3);
    const keepUrl = await page.getByRole('img', { name: 'Keep', exact: true }).getAttribute('src');
    const removedUrl = await page.getByRole('img', { name: 'Remove', exact: true }).getAttribute('src');
    await page.evaluate(() => window.audit.setMarkdown('![Keep](keep.png)\n\nThe second image was removed.', true));
    await page.waitForFunction(url => window.audit.revokedImages.includes(url), removedUrl, { timeout: 3000 });
    assert.equal(await page.getByRole('img', { name: 'Keep', exact: true }).getAttribute('src'), keepUrl);
    assert.equal(await page.evaluate(url => window.audit.revokedImages.includes(url), keepUrl), false);
    assert.equal(calls.filter(path => path === 'keep.png').length, 1);
    await page.evaluate(() => window.audit.setMarkdown('![Keep](keep.png)\n\n![Remove](remove.png)', true));
    await page.waitForFunction(old => {
      const image = document.querySelector('img[alt="Remove"]');
      return image?.naturalWidth === 1 && image.src !== old;
    }, removedUrl);
    assert.equal(calls.filter(path => path === 'remove.png').length, 2);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown cancels removed workspace-image requests and can load the path again", { timeout: 30_000 }, async () => {
  const release = deferred();
  const calls = [];
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");
  const { context, page, errors } = await fixture("markdownCopy", async (route, command, body) => {
    if (command !== 'get_workspace_image') return false;
    calls.push(body.path);
    await release.promise;
    await route.fulfill({ contentType: 'image/png', body: png });
    return true;
  });
  try {
    await trackWorkspaceImageResources(page);
    await page.evaluate(() => {
      window.audit.setImageScope('pending-image-run');
      window.audit.setMarkdown('![Pending](pending.png)', true);
    });
    await waitFor(() => calls.length === 1);
    await page.evaluate(() => window.audit.setMarkdown('The image was removed.', true));
    await page.waitForFunction(() => window.audit.abortedImagePaths.includes('pending.png'), null, { timeout: 3000 });
    release.resolve();
    await page.waitForTimeout(100);
    assert.deepEqual(await page.evaluate(() => window.audit.createdImages), []);
    await page.evaluate(() => window.audit.setMarkdown('![Pending](pending.png)', true));
    await page.waitForFunction(() => document.querySelector('img[alt="Pending"]')?.naturalWidth === 1);
    assert.equal(calls.length, 2);
    assert.deepEqual(errors, []);
  } finally { release.resolve(); await context.close(); }
});

test("Markdown retries a failed workspace image after its reference is removed and reintroduced", { timeout: 30_000 }, async () => {
  let calls = 0;
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");
  const { context, page, errors } = await fixture("markdownCopy", async (route, command) => {
    if (command !== 'get_workspace_image') return false;
    if (++calls === 1) await route.fulfill({ status: 400, json: { error: 'Unavailable' } });
    else await route.fulfill({ contentType: 'image/png', body: png });
    return true;
  });
  try {
    await page.evaluate(() => {
      window.audit.setImageScope('image-retry-run');
      window.audit.setMarkdown('![Retry](retry.png)', true);
    });
    await page.getByRole('img', { name: 'Unable to load image · Retry', exact: true }).waitFor();
    await page.evaluate(() => window.audit.setMarkdown('Removed.'));
    await page.getByText('Removed.', { exact: true }).waitFor();
    await page.evaluate(() => window.audit.setMarkdown('![Retry](retry.png)', true));
    await page.waitForFunction(() => document.querySelector('img[alt="Retry"]')?.naturalWidth === 1);
    assert.equal(calls, 2);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown image stack cards keep their individual aspect ratios when flipped and resized", async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    await page.evaluate(() => {
      const canvas = document.createElement("canvas");
      const images = [[80, 40], [40, 80], [40, 40]].map(([width, height]) => {
        canvas.width = width;
        canvas.height = height;
        return `![${width}x${height}](${canvas.toDataURL()})`;
      });
      window.audit.setMarkdown(images.join("\n\n"));
    });
    const stack = page.locator(".markdown-image-stack");
    await stack.waitFor();
    await stack.locator("img").evaluateAll(images => Promise.all(images.map(img => img.decode())));
    const checkCards = async () => {
      const cards = await stack.locator(".markdown-image-stack-card").evaluateAll(nodes => nodes.map(card => ({
        width: card.offsetWidth, height: card.offsetHeight,
        stageWidth: card.parentElement.clientWidth, stageHeight: card.parentElement.clientHeight,
      })));
      assert.equal(cards.length, 3);
      for (const [i, ratio] of [2, 0.5, 1].entries()) {
        const { width, height, stageWidth, stageHeight } = cards[i];
        assert.ok(Math.abs(width - height * ratio) <= 1, `card ${i}: ${width}x${height}`);
        assert.ok(width > 0 && width <= stageWidth && height <= stageHeight && height <= 460);
      }
    };
    await checkCards();
    await stack.press("ArrowRight");
    assert.equal(await stack.getAttribute("data-active-index"), "1");
    await checkCards();
    await page.setViewportSize({ width: 440, height: 800 });
    await checkCards();
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown stacks more than two consecutive images and flips through them on hover", { timeout: 30_000 }, async () => {
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");
  const { context, page, errors } = await fixture("markdownCopy", async (route, command, body) => {
    if (command !== "get_workspace_image") return false;
    if (body.path === "broken.png") await route.fulfill({ status: 400, json: { error: "Missing" } });
    else await route.fulfill({ contentType: "image/png", body: png });
    return true;
  });
  try {
    await page.evaluate(() => {
      window.audit.setImageScope("stack-run");
      window.audit.setMarkdown("![One](a.png)\n\n![Two](b.png)");
    });
    await page.waitForFunction(() => [...document.querySelectorAll(".markdown-content img")].filter(i => i.naturalWidth === 1).length === 2);
    assert.equal(await page.locator(".markdown-image-stack").count(), 0, "two images stay unstacked");

    await page.evaluate(() => {
      window.audit.setMarkdown([
        "Gallery:",
        "![Alpha](a.png)",
        "![Beta](b.png)",
        "![Gamma](c.png)",
        "![Delta](d.png)",
      ].join("\n"));
    });
    const stack = page.locator(".markdown-image-stack");
    await stack.waitFor();
    await page.waitForFunction(() => [...document.querySelectorAll(".markdown-image-stack img")].filter(i => i.naturalWidth === 1).length === 4);
    assert.equal(await stack.getAttribute("data-count"), "4");
    assert.equal(await stack.getAttribute("data-browse"), "false");
    assert.equal(await stack.getAttribute("data-active-index"), "0");

    await stack.hover();
    await page.waitForFunction(() => document.querySelector(".markdown-image-stack")?.getAttribute("data-browse") === "true");

    await stack.locator(".markdown-image-stack-nav.next").click();
    assert.equal(await stack.getAttribute("data-active-index"), "1");

    await stack.locator(".markdown-image-stack-nav.prev").click();
    assert.equal(await stack.getAttribute("data-active-index"), "0");

    // Click the peeking right-wing card to flip forward.
    const wing = stack.locator('.markdown-image-stack-card[data-slot="1"]');
    const bounds = await wing.boundingBox();
    await wing.click({ position: { x: bounds.width - 12, y: 60 } });
    assert.equal(await stack.getAttribute("data-active-index"), "1");

    // Jump via pagination dot and flip with keyboard arrow.
    await stack.locator(".markdown-image-stack-dot").nth(3).click();
    assert.equal(await stack.getAttribute("data-active-index"), "3");
    await stack.focus();
    await page.keyboard.press("ArrowLeft");
    assert.equal(await stack.getAttribute("data-active-index"), "2");

    // Open fullscreen lightbox from the stack and close it.
    await stack.locator(".markdown-image-stack-expand").click();
    await page.locator(".image-preview-dialog").waitFor();
    assert.equal(await page.locator(".image-preview-counter").textContent(), "3 / 4");
    await page.keyboard.press("Escape");
    await page.locator(".image-preview-dialog").waitFor({ state: "detached" });

    // A failed workspace image inside a stack renders its error fallback cleanly without crashing React.
    await page.evaluate(() => {
      window.audit.setMarkdown("![Alpha](a.png)\n\n![Broken](broken.png)\n\n![Gamma](c.png)");
    });
    await page.getByRole("img", { name: "Unable to load image · Broken", exact: true }).waitFor();
    assert.equal(await stack.getAttribute("data-count"), "3");

    // Leaving hover returns to resting stacked state.
    await page.mouse.move(1, 1);
    await page.evaluate(() => (document.activeElement instanceof HTMLElement) && document.activeElement.blur());
    await page.waitForFunction(() => document.querySelector(".markdown-image-stack")?.getAttribute("data-browse") === "false");

    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("agent prose shares the full conversation column with code and screenshots and fits split panes", async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    const path = "src/components/views/workbench/MainConversationView.tsx";
    const markdown = ["## 验证结果", "**结论：**建议保留。", `查看 [\`${path}\`](${path})。`, "### 范围",
      "- 第一项\n- 第二项", "1. 步骤一\n2. 步骤二", "> 说明", "##### 备选方案", "###### 注意事项",
      "![Screenshot](data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=)",
      `\`\`\`text\n${path}\n\`\`\``].join("\n\n");
    for (const streaming of [true, false]) {
      await page.evaluate(({ markdown, streaming }) => {
        const root = document.querySelector("#root");
        root.className = streaming ? "chat-bubble-assistant" : "chat-message-assistant";
        root.style.cssText = "width:800px; padding:0";
        window.audit.setMarkdown(markdown, streaming);
      }, { markdown, streaming });
      await page.locator(`.markdown-content${streaming ? ".streaming" : ":not(.streaming)"} h6`).waitFor();
      const metrics = await page.locator(".markdown-content").evaluate(root => {
        const style = selector => getComputedStyle(root.querySelector(selector));
        const code = root.querySelector("p code");
        const range = document.createRange();
        range.selectNodeContents(code);
        return {
          widths: [...root.querySelectorAll(".markdown-blocks-host > :is(h2,h3,h5,h6,p:not(:has(img)),ul,ol,blockquote)")].map(el => el.offsetWidth),
          image: root.querySelector("img").parentElement.offsetWidth,
          block: [root.querySelector(".code-block-wrapper").offsetWidth, style("pre code").fontSize],
          body: [style("p").fontSize, style("p").lineHeight, style("p").marginBottom, style("li").marginBottom],
          headings: [style("h2").marginTop, style("h3").marginTop, style("h3").marginBottom, style("h5").fontSize, style("h6").fontWeight],
          label: root.querySelector("p strong").textContent,
          inline: [style("p code").fontSize, code.parentElement.textContent, range.toString()],
          softBreaks: [!!code.querySelector("wbr"), !!root.querySelector("pre wbr")],
        };
      });
      assert.deepEqual(metrics.widths, Array(9).fill(800));
      assert.equal(metrics.image, 800);
      assert.deepEqual(metrics.block, [800, "13px"]);
      assert.deepEqual(metrics.body, ["14px", "22px", "12px", "6px"]);
      assert.deepEqual(metrics.headings, ["0px", "20px", "8px", "14px", "600"]);
      assert.equal(metrics.label, "结论：");
      assert.deepEqual(metrics.inline, ["13px", `查看 ${path}。`, path]);
      assert.deepEqual(metrics.softBreaks, [true, false]);
      const split = await page.locator(".markdown-content").evaluate(root => {
        document.querySelector("#root").style.width = "360px";
        return [root.querySelector("p").offsetWidth, root.scrollWidth, root.querySelector(".code-block-wrapper").offsetWidth];
      });
      assert.deepEqual(split, [360, 360, 360]);
    }
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown tables keep neutral headers, alignment, measurements and the reader's column while streaming", async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    const markdown = [
      "| 变更范围 | 状态 | 成功率 | 耗时 | 大小 | 数据 | 说明 |",
      "| :--- | :---: | ---: | ---: | ---: | ---: | --- |",
      "| `src/components/views/workbench/MainConversationView.tsx` | 通过 | 98.6% | `123.4ms` | **1,024 MB** | -22.338 | 需要复核长文本在分屏下的表现 |",
    ].join("\n");
    await page.evaluate(markdown => {
      const root = document.querySelector("#root");
      root.className = "chat-message-assistant";
      root.style.cssText = "width:360px; padding:0";
      window.audit.setMarkdown(markdown, true);
    }, markdown);
    const region = page.locator(".markdown-table-scroll");
    await page.getByRole("group", { name: "Horizontally scrollable table" }).waitFor();
    const layout = await region.evaluate(wrapper => {
      const table = wrapper.querySelector("table");
      const data = table.rows[1].cells;
      const lines = [2, 3, 4, 5].map(index => {
        const range = document.createRange();
        range.selectNodeContents(data[index].firstElementChild ?? data[index]);
        return range.getClientRects().length;
      });
      return {
        localOverflow: wrapper.scrollWidth > wrapper.clientWidth && wrapper.parentElement.scrollWidth === wrapper.offsetWidth,
        radius: getComputedStyle(wrapper).borderRadius,
        table: [getComputedStyle(table).display, getComputedStyle(table).fontSize, getComputedStyle(data[2]).fontVariantNumeric],
        alignment: [...table.rows].map(row => [...row.cells].map(cell => getComputedStyle(cell).textAlign)),
        lines, pathWidth: data[0].offsetWidth, explanationWidth: data[6].offsetWidth,
      };
    });
    assert.ok(layout.localOverflow, "wide data must not widen the transcript");
    assert.equal(layout.radius, "11px");
    assert.deepEqual(layout.table, ["table", "13px", "tabular-nums"]);
    const alignment = ["left", "center", "right", "right", "right", "right", "left"];
    assert.deepEqual(layout.alignment, [alignment, alignment]);
    assert.deepEqual(layout.lines, [1, 1, 1, 1]);
    assert.ok(layout.pathWidth >= 150 && layout.explanationWidth >= 150, "paths and prose should not become vertical strips");
    for (const accent of ["blue", "black"]) {
      const color = await region.locator("th").first().evaluate((header, accent) => {
        document.documentElement.dataset.accentColor = accent;
        return getComputedStyle(header).backgroundColor;
      }, accent);
      assert.equal(color, "rgb(252, 252, 252)", `${accent} accent: table header should match the conversation surface`);
    }
    assert.equal(await region.getAttribute("tabindex"), "0");
    await region.focus();
    await region.evaluate(el => { el.scrollLeft = 100; });
    const updated = markdown + "\n| `App.tsx` | 警告 | 82.6% | 10.5 ms | 14 KB | 1,222.324 | 有 3 项需确认 |";
    for (const streaming of [true, false]) {
      await page.evaluate(({ updated, streaming }) => window.audit.setMarkdown(updated, streaming), { updated, streaming });
      await page.locator(`.markdown-content${streaming ? ".streaming" : ":not(.streaming)"} tbody tr:nth-child(2)`).waitFor();
      assert.deepEqual(await region.evaluate(el => [el.scrollLeft, el === document.activeElement]), [100, true]);
    }
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(() => document.querySelector(".markdown-table-scroll").scrollLeft > 100);
    await page.evaluate(() => { document.querySelector("#root").style.width = "800px"; });
    await page.waitForFunction(() => !document.querySelector(".markdown-table-scroll").hasAttribute("tabindex"));
    assert.deepEqual(await region.evaluate(el => [el.offsetWidth, el.scrollWidth, el.clientWidth, el.querySelector("table").offsetWidth]), [800, 798, 798, 798]);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown tables keep inline code unboxed without changing prose or fenced code", { timeout: 30_000 }, async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    const markdown = [
      "Outside table: `P6_006_v1`.", "",
      "| `Profile` | Net (USDT) | 核心失败原因 |",
      "| --- | --- | --- |",
      "| `P6_006_v1` | `-22.338` | 三组均亏（**`long -6.029`**）；[`h03`](https://example.com) `8` 条硬风险 |",
      "", "```text", "P6_006_v1", "```",
    ].join("\n");
    await page.evaluate(markdown => {
      document.documentElement.dataset.accentColor = "black";
      window.audit.setMarkdown(markdown);
    }, markdown);
    await page.locator(".markdown-content table").waitFor();

    for (const shell of ["", "chat-message-assistant", "transcript-message-bubble", "thinking-card-body"]) {
      await page.evaluate(shell => {
        document.querySelector("#root").className = shell;
        document.querySelector(".markdown-content").classList.toggle("thinking-markdown", shell === "thinking-card-body");
      }, shell);
      const appearance = await page.locator(".markdown-content").evaluate(markdown => {
        const style = element => {
          const css = getComputedStyle(element);
          return {
            background: css.backgroundColor, border: css.borderTopWidth,
            radius: css.borderTopLeftRadius, padding: css.padding,
            font: css.fontFamily, color: css.color,
          };
        };
        return {
          cells: [...markdown.querySelectorAll("table code")].map(code => ({
            ...style(code), surroundingColor: getComputedStyle(code.parentElement).color,
          })),
          prose: style(markdown.querySelector("p code")),
          blockText: markdown.querySelector("pre code").textContent,
        };
      });
      assert.equal(appearance.cells.length, 6);
      for (const cell of appearance.cells) {
        assert.equal(cell.background, "rgba(0, 0, 0, 0)", `${shell}: no inline card background`);
        assert.equal(cell.border, "0px", `${shell}: no inline card border`);
        assert.equal(cell.radius, "0px");
        assert.equal(cell.padding, "0px", `${shell}: no extra inset around table values`);
        assert.equal(cell.color, cell.surroundingColor);
        assert.equal(cell.font, appearance.prose.font, "keep code in the shared monospace font");
      }
      assert.notEqual(appearance.prose.background, "rgba(0, 0, 0, 0)", `${shell}: prose inline code keeps its chip background`);
      assert.notEqual(appearance.prose.padding, "0px", "prose inline code keeps its chip padding");
      assert.notEqual(appearance.prose.radius, "0px", "prose inline code keeps its chip radius");
      assert.equal(appearance.blockText, "P6_006_v1\n");
      assert.equal(await page.locator(".code-copy-btn").count(), 1, "fenced code keeps its copy control");
    }
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown block copy controls copy only their current code and recover from clipboard denial", { timeout: 30_000 }, async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    await page.evaluate(() => {
      window.audit.copies = [];
      const originalExecCommand = document.execCommand?.bind(document);
      document.execCommand = (command, ...args) => {
        if (command === "copy" && window.audit.rejectCopy) return false;
        return originalExecCommand ? originalExecCommand(command, ...args) : false;
      };
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
        writeText: async text => {
          if (window.audit.rejectCopy) throw new Error("Clipboard denied");
          window.audit.copies.push(text);
        },
      } });
    });
    const buttons = page.locator(".code-copy-btn");
    assert.equal(await buttons.count(), 2);
    assert.equal(await page.locator("p .code-copy-btn").count(), 0);
    await buttons.first().locator("svg.code-copy-icon").click();
    await page.waitForFunction(() => document.querySelector(".code-copy-btn").classList.contains("copied"));
    assert.equal(await buttons.first().getAttribute("aria-label"), "Copied");
    assert.deepEqual(await page.evaluate(() => window.audit.copies), ['printf "<tag> & 中文"\npwd\n']);
    await buttons.last().focus();
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => window.audit.copies.length === 2);
    assert.equal(await page.evaluate(() => window.audit.copies.at(-1)), 'print("second")\n');

    await page.evaluate(() => window.audit.setMarkdown("```sh\necho streaming", true));
    await page.waitForFunction(() => document.querySelectorAll(".code-copy-btn").length === 1);
    assert.equal(await buttons.count(), 1);
    await buttons.first().click();
    await page.waitForFunction(() => window.audit.copies.length === 3);
    assert.equal(await page.evaluate(() => window.audit.copies.at(-1)), "echo streaming\n");
    await page.evaluate(() => window.audit.setMarkdown("```sh\necho streaming updated", true));
    await page.waitForFunction(() => document.querySelector("pre code")?.textContent === "echo streaming updated\n");
    await buttons.first().click();
    await page.waitForFunction(() => window.audit.copies.length === 4);
    assert.equal(await page.evaluate(() => window.audit.copies.at(-1)), "echo streaming updated\n");

    await page.evaluate(() => {
      window.audit.setMarkdown("```\nretry after denial\n```");
      window.audit.rejectCopy = true;
    });
    await buttons.first().click();
    assert.equal(await buttons.first().getAttribute("aria-label"), "Copy to clipboard");
    assert.equal(await page.evaluate(() => window.audit.copies.length), 4);
    await page.evaluate(() => { window.audit.rejectCopy = false; });
    await buttons.first().click();
    await page.waitForFunction(() => window.audit.copies.length === 5);
    assert.equal(await page.evaluate(() => window.audit.copies.at(-1)), "retry after denial\n");
    await page.waitForFunction(() => !document.querySelector(".code-copy-btn").classList.contains("copied"));
    assert.equal(await buttons.first().getAttribute("aria-label"), "Copy to clipboard");
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("Markdown long code blocks reserve horizontal scroll inside the card from first render and react to resize", { timeout: 30_000 }, async () => {
  const { context, page, errors } = await fixture("markdownCopy");
  try {
    const longLine = "Search the live web and return the most relevant URLs and content. ".repeat(8);
    await page.evaluate(longLine => {
      window.audit.setMarkdown(`\`\`\`text\n${longLine}\n\`\`\`\n\n\`\`\`bash\npwd\n\`\`\``, false);
    }, longLine);
    const longBlock = page.locator(".code-block-wrapper pre").filter({ hasText: longLine.trim() });
    await longBlock.waitFor();
    const initial = await page.evaluate(() => [...document.querySelectorAll(".code-block-wrapper")].map(wrapper => {
      const pre = wrapper.querySelector("pre");
      const wr = wrapper.getBoundingClientRect();
      const pr = pre.getBoundingClientRect();
      const ws = getComputedStyle(wrapper);
      const ps = getComputedStyle(pre);
      return {
        overflowAttr: wrapper.getAttribute("data-overflow-x"),
        wrapperOverflow: ws.overflow,
        preOverflowX: ps.overflowX,
        preOverflowY: ps.overflowY,
        preInsideWrapper: pr.bottom <= wr.bottom + 0.5 && pr.top >= wr.top - 0.5,
      };
    }));
    assert.equal(initial[0].overflowAttr, "true", "overflowing code block must synchronously reserve horizontal scroll");
    assert.equal(initial[0].wrapperOverflow, "hidden");
    assert.equal(initial[0].preOverflowX, "scroll");
    assert.equal(initial[0].preOverflowY, "hidden");
    assert.equal(initial[0].preInsideWrapper, true);
    assert.equal(initial[1].overflowAttr, null, "short code block should not reserve an empty horizontal scrollbar");
    assert.equal(initial[1].preOverflowX, "auto");
    assert.equal(initial[1].preOverflowY, "hidden");
    assert.equal(initial[1].preInsideWrapper, true);

    // Sample the painted scrollbar at rest, away from the code above it.
    const screenshot = await longBlock.screenshot({ scale: "css" });
    const hasVisibleThumb = await page.evaluate(async png => {
      const image = new Image();
      image.src = `data:image/png;base64,${png}`;
      await image.decode();
      const canvas = document.createElement("canvas");
      canvas.width = image.width - 8;
      canvas.height = 6;
      const ctx = canvas.getContext("2d");
      ctx.drawImage(image, -4, canvas.height - image.height + 2);
      const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
      return pixels.some((channel, i) => i % 4 === 0 && channel >= 96);
    }, screenshot.toString("base64"));
    assert.ok(hasVisibleThumb, "the horizontal scrollbar thumb stands out against the dark block");

    // Narrowing the viewport until the short line overflows must promote it,
    // and widening it again must restore the compact state.
    await page.evaluate(() => {
      window.audit.setMarkdown("```bash\necho medium_length_command_for_resize_test\n```", false);
      const root = document.querySelector(".markdown-content");
      root.style.width = "160px";
    });
    await page.waitForFunction(() => document.querySelector(".code-block-wrapper")?.getAttribute("data-overflow-x") === "true");
    await page.evaluate(() => {
      const root = document.querySelector(".markdown-content");
      root.style.width = "640px";
    });
    await page.waitForFunction(() => document.querySelector(".code-block-wrapper")?.getAttribute("data-overflow-x") === null);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

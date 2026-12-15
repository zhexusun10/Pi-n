import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { StreamingMarkdownCache, whenMathReady } from "../services/streamingMarkdown";
import { observeElementResize } from "../services/sharedResizeObserver";
import { copyTextToClipboard } from "../services/externalLink";
import { segmentMarkdownImageStacks } from "../services/markdownImageStack";
import { t } from "../i18n";
import { useWorkspaceImages } from "./WorkspaceImages";
import { MarkdownImageStack } from "./MarkdownImageStack";
import { decorateStatusIcons } from "./markdownStatusIcons";
import { ImagePreviewModal, type PreviewImageItem } from "./modals/ImagePreviewModal";
import { ImageContextMenu } from "./ui/ImageContextMenu";
import type { ContextMenuAnchor } from "./ui/context-menu";
import type { ImageActionTarget } from "../services/imageActions";

function syncBlockOverflow(container: HTMLElement): void {
  const wrappers = container.querySelectorAll<HTMLElement>(".code-block-wrapper, .markdown-table-scroll");
  const updates: Array<[HTMLElement, boolean]> = [];
  for (const wrapper of wrappers) {
    const scroller = wrapper.classList.contains("markdown-table-scroll") ? wrapper : wrapper.querySelector("pre");
    if (!scroller) continue;
    const overflows = scroller.clientWidth > 0 && scroller.scrollWidth > scroller.clientWidth + 1;
    const had = wrapper.getAttribute("data-overflow-x") === "true";
    if (overflows !== had) updates.push([wrapper, overflows]);
  }
  for (const [wrapper, overflows] of updates) {
    if (overflows) wrapper.setAttribute("data-overflow-x", "true");
    else wrapper.removeAttribute("data-overflow-x");
    if (!wrapper.classList.contains("markdown-table-scroll")) continue;
    // Only add a keyboard stop when there are off-screen columns to reach.
    if (overflows) {
      wrapper.tabIndex = 0;
      wrapper.setAttribute("role", "group");
      wrapper.setAttribute("aria-label", t("可横向滚动的表格"));
    } else {
      wrapper.removeAttribute("tabindex");
      wrapper.removeAttribute("role");
      wrapper.removeAttribute("aria-label");
    }
  }
}

// Keep short measurements together, including signs, grouped digits and units
// separated by spaces. Long IDs, paths and explanations must still wrap.
const TABLE_MEASURE = /^[~≈<>≤≥±+−$€¥£-]?\s*\d[\d.,]*(?:e[+-]?\d+)?(?:\s*[%％‰×°µμ\p{L}/²³]{1,8})?$/iu;

function prepareReadingLayout(fragment: DocumentFragment): void {
  decorateStatusIcons(fragment);
  // Inspect only new cells, including values wrapped in code or emphasis.
  for (const cell of fragment.querySelectorAll("td")) {
    const value = cell.textContent.trim();
    if (value.length <= 24 && TABLE_MEASURE.test(value)) cell.classList.add("markdown-table-measure");
    else if (value.length > 12) cell.classList.add("markdown-table-detail");
  }
  // Prefer wrapping long inline paths at directories. <wbr> adds no characters
  // to a selection, unlike zero-width spaces. Never split markup or block code.
  for (const code of fragment.querySelectorAll("code:not(pre code)")) {
    if (code.childElementCount) continue;
    const text = code.textContent;
    if (text.length < 24 || text.length > 2048 || /\s/.test(text)) continue;
    const parts = text.match(/[^\\/]*[\\/]+|[^\\/]+/g);
    if (!parts || parts.length < 2) continue;
    code.replaceChildren(parts[0]);
    for (let i = 1; i < parts.length; i++) code.append(document.createElement("wbr"), parts[i]);
  }
}

function commitMarkdownTail(container: HTMLElement, keep: number, fragment: DocumentFragment): void {
  prepareReadingLayout(fragment);
  // Appending a row changes the entire GFM block. Keep the scroll viewport
  // mounted while that table grows so focus and the reader's column survive.
  const current = container.childNodes[keep];
  const next = fragment.firstChild;
  if (current instanceof HTMLElement && current.classList.contains("markdown-table-scroll") &&
      next instanceof HTMLElement && next.classList.contains("markdown-table-scroll") &&
      current.querySelector("thead")?.isEqualNode(next.querySelector("thead"))) {
    current.replaceChildren(...next.childNodes);
    next.remove();
    keep++;
  }
  while (container.childNodes.length > keep) container.removeChild(container.lastChild!);
  container.appendChild(fragment);
}

function syncMarkdownDom(container: HTMLElement, html: string, prevKeys: string[]): string[] {
  const template = document.createElement("template");
  template.innerHTML = html;
  const incoming = Array.from(template.content.childNodes);
  const nextKeys = incoming.map(node =>
    node.nodeType === 1 ? (node as Element).outerHTML : `\0${node.nodeType}:${node.textContent ?? ""}`
  );
  // Keep unchanged leading top-level blocks mounted across streaming updates so
  // settled paragraphs, loaded images and text selection are never torn down.
  let prefix = 0;
  const limit = Math.min(prevKeys.length, nextKeys.length, container.childNodes.length);
  while (prefix < limit && prevKeys[prefix] === nextKeys[prefix]) prefix++;
  const fragment = document.createDocumentFragment();
  for (let i = prefix; i < incoming.length; i++) fragment.appendChild(incoming[i]);
  commitMarkdownTail(container, prefix, fragment);
  return nextKeys;
}

type DomSyncState =
  | { mode: "raw"; keys: string[] }
  | { mode: "blocks"; blocks: string[]; counts: number[] };

function syncMarkdownBlocks(
  container: HTMLElement,
  nextBlocks: string[],
  prev: DomSyncState,
): DomSyncState {
  const prevBlocks = prev.mode === "blocks" ? prev.blocks : [];
  const prevCounts = prev.mode === "blocks" ? prev.counts : [];
  let prefix = 0;
  let keepNodes = 0;
  const maxPrefix = Math.min(prevBlocks.length, nextBlocks.length);
  while (prefix < maxPrefix && prevBlocks[prefix] === nextBlocks[prefix]) {
    keepNodes += prevCounts[prefix];
    prefix++;
  }
  if (container.childNodes.length < keepNodes) {
    prefix = 0;
    keepNodes = 0;
  }
  const counts = prevCounts.slice(0, prefix);
  const fragment = document.createDocumentFragment();
  if (prefix < nextBlocks.length) {
    const template = document.createElement("template");
    for (let i = prefix; i < nextBlocks.length; i++) {
      template.innerHTML = nextBlocks[i];
      counts.push(template.content.childNodes.length);
      fragment.appendChild(template.content);
    }
  }
  commitMarkdownTail(container, keepNodes, fragment);
  return { mode: "blocks", blocks: nextBlocks, counts };
}

const STREAMING_CURSOR_TAG_RE = /<\/(?:p|li|code|h[1-6]|blockquote|td|th)>/i;

function injectCursorIntoBlocks(blocks: string[], cursorHtml: string): string[] {
  if (blocks.length === 0) return [cursorHtml];
  const next = blocks.slice();
  for (let i = next.length - 1; i >= 0; i--) {
    if (STREAMING_CURSOR_TAG_RE.test(next[i])) {
      next[i] = injectStreamingCursor(next[i], cursorHtml);
      return next;
    }
  }
  for (let i = next.length - 1; i >= 0; i--) {
    if (next[i].includes("</")) {
      next[i] = injectStreamingCursor(next[i], cursorHtml);
      return next;
    }
  }
  next[next.length - 1] += cursorHtml;
  return next;
}
interface MarkdownRendererProps {
  content: string;
  className?: string;
  isStreaming?: boolean;
  streamingCursor?: boolean;
}

export function injectStreamingCursor(html: string, cursorHtml: string): string {
  if (!html) return cursorHtml;
  const regex = new RegExp(STREAMING_CURSOR_TAG_RE, "gi");
  let lastMatch: RegExpExecArray | null = null;
  let m: RegExpExecArray | null;
  while ((m = regex.exec(html)) !== null) {
    lastMatch = m;
  }
  if (lastMatch) {
    return html.slice(0, lastMatch.index) + cursorHtml + html.slice(lastMatch.index);
  }
  const lastClose = html.lastIndexOf("</");
  if (lastClose !== -1) {
    return html.slice(0, lastClose) + cursorHtml + html.slice(lastClose);
  }
  return html + cursorHtml;
}

interface MarkdownHtmlBlocksProps {
  blocks: string[] | null;
  html: string;
}

const MarkdownHtmlBlocks: React.FC<MarkdownHtmlBlocksProps> = React.memo(({ blocks, html }) => {
  const hostRef = useRef<HTMLDivElement>(null);
  const domSyncRef = useRef<DomSyncState>({ mode: "blocks", blocks: [], counts: [] });
  const lastContainerRef = useRef<HTMLDivElement | null>(null);
  const hasScrollableBlocks = html.includes("code-block-wrapper") || html.includes("markdown-table-scroll");

  useLayoutEffect(() => {
    const container = hostRef.current;
    if (!container) return;
    if (lastContainerRef.current !== container) {
      lastContainerRef.current = container;
      domSyncRef.current = { mode: "blocks", blocks: [], counts: [] };
    }
    if (blocks !== null) {
      domSyncRef.current = syncMarkdownBlocks(container, blocks, domSyncRef.current);
    } else {
      const prevKeys = domSyncRef.current.mode === "raw" ? domSyncRef.current.keys : [];
      domSyncRef.current = { mode: "raw", keys: syncMarkdownDom(container, html, prevKeys) };
    }
    if (hasScrollableBlocks) syncBlockOverflow(container);
  }, [blocks, html, hasScrollableBlocks]);

  useEffect(() => {
    if (!hasScrollableBlocks) return;
    const container = hostRef.current;
    if (!container) return;
    return observeElementResize(container, () => syncBlockOverflow(container));
  }, [hasScrollableBlocks]);

  const ssrHtml = typeof document === "undefined" ? { dangerouslySetInnerHTML: { __html: html } } : {};
  return <div ref={hostRef} className="markdown-blocks-host" {...ssrHtml} />;
});

MarkdownHtmlBlocks.displayName = "MarkdownHtmlBlocks";

export const MarkdownRenderer: React.FC<MarkdownRendererProps> = React.memo(
  ({ content, className = "", isStreaming = false, streamingCursor = false }) => {
    const root = useRef<HTMLDivElement>(null);
    // Discard cached placeholder HTML once, without replacing settled DOM blocks.
    const [mathReady, setMathReady] = useState(false);
    const cache = useMemo(() => new StreamingMarkdownCache(), [mathReady]);
    const copyTimers = useRef(new Map<HTMLButtonElement, ReturnType<typeof setTimeout>>());
    const copyLabel = t("复制到剪贴板");
    const decoratedBlocksRef = useRef<{ label: string; map: Map<string, string> }>({
      label: "",
      map: new Map(),
    });
    useEffect(() => () => {
      for (const timer of copyTimers.current.values()) clearTimeout(timer);
      copyTimers.current.clear();
    }, []);

    const renderedResult = useMemo(() => {
      const cursorHtml = '<span class="thinking-streaming-cursor"></span>';
      try {
        const { html: rendered, blocks } = cache.renderBlocks(content, isStreaming);
        if (blocks !== null) {
          const withCursor = isStreaming && streamingCursor
            ? injectCursorIntoBlocks(blocks, cursorHtml)
            : blocks;
          const prevMap = decoratedBlocksRef.current.label === copyLabel
            ? decoratedBlocksRef.current.map
            : null;
          const nextMap = new Map<string, string>();
          const decoratedBlocks = withCursor.map(block => {
            if (!block.includes("<pre") && !block.includes("<table>")) return block;
            const cached = prevMap?.get(block);
            const decorated = cached ?? decorateMarkdownBlock(block, copyLabel);
            nextMap.set(block, decorated);
            return decorated;
          });
          decoratedBlocksRef.current = { label: copyLabel, map: nextMap };
          return { html: decoratedBlocks.join(""), blocks: decoratedBlocks };
        }
        decoratedBlocksRef.current = { label: copyLabel, map: new Map() };
        const html = isStreaming && streamingCursor
          ? injectStreamingCursor(rendered, cursorHtml)
          : rendered;
        return { html: decorateMarkdownBlock(html, copyLabel), blocks: null };
      } catch (err) {
        console.error("Markdown parse error:", err);
        const fallback = `<p>${escapeHtml(content)}</p>`;
        const html = isStreaming && streamingCursor
          ? injectStreamingCursor(fallback, cursorHtml)
          : fallback;
        return { html, blocks: [html] };
      }
    }, [cache, content, isStreaming, streamingCursor, copyLabel]);
    const sanitizedHtml = renderedResult.html;
    const pendingMath = sanitizedHtml.includes('class="math-pending"');
    useEffect(() => {
      if (!pendingMath) return;
      return whenMathReady(() => setMathReady(true));
    }, [pendingMath]);

    const segments = useMemo(
      () => segmentMarkdownImageStacks(renderedResult.blocks, sanitizedHtml),
      [renderedResult, sanitizedHtml],
    );

    const imageScopeKey = useWorkspaceImages(root, sanitizedHtml);
    const [previewState, setPreviewState] = useState<{ items: PreviewImageItem[]; index: number } | null>(null);
    const [imageMenu, setImageMenu] = useState<{
      anchor: ContextMenuAnchor;
      target: ImageActionTarget;
      previewImg: HTMLImageElement;
    } | null>(null);

    const openImagePreview = useCallback((clickedImg: HTMLImageElement) => {
      const container = root.current;
      if (!container || !container.contains(clickedImg)) return;
      const items: PreviewImageItem[] = [];
      let clickedIndex = -1;
      for (const img of container.querySelectorAll<HTMLImageElement>("img")) {
        if (img.getAttribute("aria-busy") === "true") continue;
        const src = img.currentSrc || img.getAttribute("src") || "";
        if (!src) continue;
        if (img === clickedImg) clickedIndex = items.length;
        const workspacePath = img.dataset.workspacePath || undefined;
        const name = img.getAttribute("title") || img.alt || workspacePath?.split(/[\\/]/).pop() || undefined;
        items.push({
          src,
          workspacePath,
          alt: img.alt || name,
          name,
        });
      }
      if (clickedIndex >= 0 && items.length > 0) {
        setPreviewState({ items, index: clickedIndex });
      }
    }, []);

    const handleClick = async (event: React.MouseEvent) => {
      const target = event.target;
      const copyBtn = target instanceof Element ? target.closest<HTMLButtonElement>("button.code-copy-btn") : null;
      if (copyBtn && event.currentTarget.contains(copyBtn)) {
        const codeBlock = copyBtn.closest(".code-block-wrapper")?.querySelector("pre code");
        if (!codeBlock) return;
        event.preventDefault();
        event.stopPropagation();

        try {
          if (!await copyTextToClipboard(codeBlock.textContent || "")) return;
          if (!copyBtn.isConnected) return;
          clearTimeout(copyTimers.current.get(copyBtn));
          copyBtn.classList.add("copied");
          copyBtn.setAttribute("aria-label", t("已复制"));
          copyTimers.current.set(copyBtn, setTimeout(() => {
            copyBtn.classList.remove("copied");
            copyBtn.setAttribute("aria-label", copyLabel);
            copyTimers.current.delete(copyBtn);
          }, 1800));
        } catch (error) {
          console.warn("Copy code failed:", error);
        }
        return;
      }

      const img = target instanceof Element ? target.closest<HTMLImageElement>("img") : null;
      if (
        img &&
        event.currentTarget.contains(img) &&
        !img.closest(".markdown-image-stack") &&
        !img.closest("a[href]") &&
        img.getAttribute("aria-busy") !== "true" &&
        (img.currentSrc || img.getAttribute("src"))
      ) {
        event.preventDefault();
        event.stopPropagation();
        openImagePreview(img);
      }
    };

    const handleContextMenu = (event: React.MouseEvent) => {
      const target = event.target;
      const img = target instanceof Element
        ? (target.closest<HTMLImageElement>("img")
          ?? target.closest(".markdown-image-stack-card")?.querySelector<HTMLImageElement>("img")
          ?? null)
        : null;
      if (!img || !event.currentTarget.contains(img) || img.getAttribute("aria-busy") === "true") {
        return;
      }
      const src = img.currentSrc || img.getAttribute("src") || "";
      if (!src) return;
      event.preventDefault();
      event.stopPropagation();
      const workspacePath = img.dataset.workspacePath || undefined;
      const name = img.getAttribute("title") || workspacePath?.split(/[\\/]/).pop() || img.alt || undefined;
      setImageMenu({
        anchor: {
          x: event.clientX,
          y: event.clientY,
          trigger: img,
        },
        target: {
          src,
          workspacePath,
          name,
          alt: img.alt || undefined,
        },
        previewImg: img,
      });
    };

    return (
      <>
        <div key={imageScopeKey} ref={root}
          className={`markdown-content ${isStreaming ? "streaming" : ""} ${className}`}
          onClick={handleClick}
          onContextMenu={handleContextMenu}
        >
          {segments ? (
            segments.map(segment =>
              segment.type === "image-stack" ? (
                <MarkdownImageStack
                  key={segment.key}
                  images={segment.images}
                  imageScopeKey={imageScopeKey}
                  trailingCursor={segment.trailingCursor}
                />
              ) : (
                <MarkdownHtmlBlocks
                  key={segment.key}
                  blocks={segment.blocks}
                  html={segment.html}
                />
              )
            )
          ) : (
            <MarkdownHtmlBlocks
              key="html-0"
              blocks={renderedResult.blocks}
              html={sanitizedHtml}
            />
          )}
        </div>
        {imageMenu && (
          <ImageContextMenu
            anchor={imageMenu.anchor}
            target={imageMenu.target}
            onPreview={() => openImagePreview(imageMenu.previewImg)}
            onClose={() => setImageMenu(null)}
          />
        )}
        <ImagePreviewModal
          images={previewState?.items ?? []}
          index={previewState?.index ?? null}
          onChangeIndex={(next) => setPreviewState((prev) => (prev ? { ...prev, index: next } : null))}
          onClose={() => setPreviewState(null)}
        />
      </>
    );
  }
);

MarkdownRenderer.displayName = "MarkdownRenderer";

function decorateMarkdownBlock(html: string, label: string): string {
  // The allowlist normalizes all table tags and strips their attributes. Wrap
  // them afterwards so raw HTML and GFM retain native table layout/semantics.
  if (html.includes("<table>")) {
    html = html.replaceAll("<table>", '<div class="markdown-table-scroll"><table>')
      .replaceAll("</table>", "</table></div>");
  }
  if (!html.includes("<pre")) return html;
  const escapedLabel = escapeHtml(label);
  // Decorate parsed block code only; leave inline code and cached Markdown HTML unchanged.
  return html.replace(/<pre\b[^>]*>\s*<code\b[^>]*>[\s\S]*?<\/code>\s*<\/pre>/gi, block =>
    `<div class="code-block-wrapper">${block}<button type="button" class="code-copy-btn" aria-label="${escapedLabel}">` +
    '<svg class="code-copy-icon" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/></svg>' +
    '<svg class="code-copy-check" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false"><path d="m5 12 4 4L19 6"/></svg></button></div>');
}

function escapeHtml(str: string): string {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#039;");
}

export default MarkdownRenderer;

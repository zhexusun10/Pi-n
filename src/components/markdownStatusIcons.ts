const circle = '<circle cx="12" cy="12" r="10"/>';
const dot = circle + '<circle cx="12" cy="12" r="2.5" fill="currentColor" stroke="none"/>';
const statusIcons = new Map<string, [string, string]>([
  ["✅", ["success", circle + '<path d="m8 12 3 3 5-6"/>']],
  ["🟢", ["success", dot]],
  ["🟡", ["warning", dot]],
  ["🔴", ["danger", dot]],
  ["⚪", ["waiting", circle]],
  ["❌", ["danger", circle + '<path d="m9 9 6 6m0-6-6 6"/>']],
  ["⚠", ["warning", '<path d="M10.3 4a2 2 0 0 1 3.4 0l8 14a2 2 0 0 1-1.7 3H4a2 2 0 0 1-1.7-3zM12 9v4m0 4h.01"/>']],
  ["ℹ", ["info", circle + '<path d="M12 11v5m0-9h.01"/>']],
]);
const statusMarker = new RegExp(`([${[...statusIcons.keys()].join("")}])\uFE0F?(?!\uFE0E)`, "gu");

function statusIcon(symbol: string, original: string): HTMLElement {
  const [tone, shape] = statusIcons.get(symbol)!;
  const icon = document.createElement("span");
  icon.className = `markdown-status-icon is-${tone}`;
  // Only fixed shapes enter SVG. Keep the actual character selectable and accessible.
  icon.innerHTML = '<span></span><svg class="lucide" viewBox="0 0 24 24" fill="none" stroke="currentColor" ' +
    `stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${shape}</svg>`;
  icon.firstChild!.textContent = original;
  return icon;
}

/** Decorate only the newly mounted, sanitized Markdown tail, never the source or attributes. */
export function decorateStatusIcons(fragment: DocumentFragment): void {
  const walker = document.createTreeWalker(fragment, NodeFilter.SHOW_TEXT);
  let node = walker.nextNode() as Text | null;
  while (node) {
    const text = node;
    node = walker.nextNode() as Text | null;
    if (text.data.search(statusMarker) < 0 || text.parentElement?.closest("pre, code, kbd, samp, .katex, .math-error")) continue;
    // Top-level nodes must stay one-for-one with the streaming block cache.
    const replacement = text.parentNode === fragment ? document.createElement("span") : document.createDocumentFragment();
    let start = 0;
    for (const match of text.data.matchAll(statusMarker)) {
      replacement.append(text.data.slice(start, match.index), statusIcon(match[1], match[0]));
      start = match.index + match[0].length;
    }
    replacement.append(text.data.slice(start));
    text.replaceWith(replacement);
  }
}

const circle = '<circle cx="12" cy="12" r="10"/>';
const dot = circle + '<circle cx="12" cy="12" r="2.5" fill="currentColor" stroke="none"/>';
const statusIcons = new Map<string, [string, string]>();

// Each alias is one code point. Match the optional emoji selector separately.
function register(symbols: string, tone: string, shape: string) {
  for (const symbol of symbols) statusIcons.set(symbol, [tone, shape]);
}

register("✅✔☑", "success", circle + '<path d="m8 12 3 3 5-6"/>');
register("❌❎", "danger", circle + '<path d="m9 9 6 6m0-6-6 6"/>');
register("⚠", "warning", '<path d="M10.3 4a2 2 0 0 1 3.4 0l8 14a2 2 0 0 1-1.7 3H4a2 2 0 0 1-1.7-3zM12 9v4m0 4h.01"/>');
register("ℹ", "info", circle + '<path d="M12 11v5m0-9h.01"/>');
register("❗❕", "danger", circle + '<path d="M12 8v5m0 3h.01"/>');
register("❓❔", "info", circle + '<path d="M9 9a3 3 0 1 1 4 2.83c-1 .42-1 1-1 1.67M12 17h.01"/>');

register("▶", "success", circle + '<path d="m10 8 6 4-6 4z"/>');
register("⏸", "warning", circle + '<path d="M10 8.5v7m4-7v7"/>');
register("⏹🛑", "danger", circle + '<rect x="8.5" y="8.5" width="7" height="7" rx="1"/>');
register("⏯", "info", '<path d="m3 5 10 7-10 7zM17 5v14m4-14v14"/>');
register("🚫⛔", "danger", circle + '<path d="M5 5l14 14"/>');
register("🔄🔃🔁", "info", '<path d="M21 4v6h-6M3 20v-6h6M3.5 9A9 9 0 0 1 21 10M20.5 15A9 9 0 0 1 3 14"/>');
register("⏳⌛", "warning", '<path d="M5 3h14M5 21h14M7 3v4l10 10v4M17 3v4L7 17v4"/>');
register("🕒⏰", "waiting", circle + '<path d="M12 6v6l4 2"/>');

register("🟢", "success", dot);
register("🟡", "warning", dot);
register("🔴", "danger", dot);
register("🔵", "blue", dot);
register("🟠", "orange", dot);
register("🟣", "purple", dot);
register("🟤", "brown", dot);
register("⚫", "neutral", dot);
register("⚪", "waiting", circle);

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

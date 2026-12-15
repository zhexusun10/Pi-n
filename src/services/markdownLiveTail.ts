import { marked, type Token } from "marked";

// Reparse the header and the last (possibly unfinished) line of a top-level
// table/fence. Never splice untrusted source into HTML. Both halves must be
// independently parsed and sanitized, with no cross-block HTML or references.
type LiveTail = {
  kind: "table" | "code";
  sourcePrefix: string;
  opener: string;
  htmlPrefix: string;
  blocks: string[];
};

const codeEnd = "\n</code></pre>\n";

export function rememberLiveTail(source: string, token: Token | undefined, blocks: string[]): LiveTail | undefined {
  if (!token || (token.type !== "code" && token.type !== "table")) return;
  const raw = token.raw;
  if (!source.endsWith(raw)) return;
  const html = blocks.at(-1)!;
  if (token.type === "table") {
    const row = raw.lastIndexOf("\n", raw.length - 2) + 1;
    const start = html.lastIndexOf("<tr>");
    if (!token.rows.length || raw[row] !== "|" || start < 0 || !html.includes("<tbody>")) return;
    const opener = raw.slice(0, raw.indexOf("\n", raw.indexOf("\n") + 1) + 1);
    if (!opener.startsWith("|")) return;
    return { kind: "table", sourcePrefix: source.slice(0, source.length - raw.length + row),
      opener, htmlPrefix: html.slice(0, start), blocks };
  }
  // Only unindented fences: indentation removal in nested fences is contextual.
  const fence = /^(`{3,}|~{3,})[^\n]*\n/.exec(raw);
  if (!fence || !raw.endsWith(`\n${fence[1]}\n`) || !html.endsWith(codeEnd)) return;
  const last = raw.length - fence[1].length - 3;
  if (last < fence[0].length || raw[last] === "\n") return;
  const line = raw.lastIndexOf("\n", last) + 1;
  const split = html.lastIndexOf("\n", html.length - codeEnd.length - 1) + 1;
  if (!split) return;
  return { kind: "code", sourcePrefix: source.slice(0, source.length - raw.length + line),
    opener: fence[0], htmlPrefix: html.slice(0, split), blocks };
}

export function renderLiveTail(previous: LiveTail, source: string, sanitize: (html: string) => string) {
  if (!source.startsWith(previous.sourcePrefix)) return;
  const rest = source.slice(previous.sourcePrefix.length);
  if (previous.kind === "table" && (!rest.startsWith("|") || rest.includes("<"))) return;
  if (previous.kind === "code" && (!rest || rest.startsWith("\n"))) return;
  const options = { ...marked.defaults, gfm: true, breaks: true };
  const tokens = marked.lexer(previous.opener + rest, options);
  const token = tokens[0];
  if (tokens.length !== 1 || token.type !== previous.kind || token.raw !== previous.opener + rest) return;
  const html = sanitize(marked.parser(tokens, options));
  const start = previous.kind === "table" ? html.indexOf("<tbody>") : html.indexOf(">", "<pre>".length);
  if (start < 0) return;
  const block = previous.htmlPrefix + html.slice(start + (previous.kind === "table" ? "<tbody>".length : 1));
  const blocks = previous.blocks.slice();
  blocks[blocks.length - 1] = block;
  // When new lines arrived, advance the checkpoint by their rendered length.
  // The token is for the suffix, but its last line is also the full last line.
  const tail = rememberLiveTail(previous.opener + rest, token, blocks);
  if (tail) tail.sourcePrefix = previous.sourcePrefix + tail.sourcePrefix.slice(previous.opener.length);
  return { tail, blocks };
}

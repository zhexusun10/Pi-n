// Keep the request readable in chat while retaining the full instructions for copy,
// edit and replay. Slash drafts have no summary, but share the same definition line.
export const HOOK_MESSAGE_PREFIX = "Ambient Hook · ";
export const HOOK_GUIDE_SEPARATOR = "\n\n---\n\n";

export function authoredHookId(text: string) {
  if (!text.includes("ambient-hooks")) return;
  // A request can mention another Hook. Prefer the definition in the generated guide.
  const boundary = text.startsWith(HOOK_MESSAGE_PREFIX) ? text.lastIndexOf(HOOK_GUIDE_SEPARATOR) : -1;
  const guide = boundary < 0 ? text : text.slice(boundary + HOOK_GUIDE_SEPARATOR.length);
  return guide.match(/^hook\.json[:：].*[/\\]ambient-hooks[/\\][^/\\\r\n]+[/\\]([\w-]{1,64})[/\\]hook\.json[ \t]*$/m)?.[1];
}

export function ambientHookSummaryEnd(text: string) {
  if (!text.startsWith(HOOK_MESSAGE_PREFIX) || !authoredHookId(text)) return;
  const end = text.lastIndexOf(HOOK_GUIDE_SEPARATOR);
  if (end > 0) return end;
}

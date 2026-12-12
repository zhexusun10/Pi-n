// The guide stays in the original instruction for replay and artifact lookup.
// Display, copy and editing use only the request above the generated separator.
export const HOOK_MESSAGE_PREFIX = "Ambient Hook · ";
export const HOOK_GUIDE_SEPARATOR = "\n\n---\n\n";

export function authoredHookId(text: string) {
  if (!text.includes("ambient-hooks")) return;
  // A request can mention another Hook. Prefer the definition in the generated guide.
  const boundary = text.startsWith(HOOK_MESSAGE_PREFIX) ? text.lastIndexOf(HOOK_GUIDE_SEPARATOR) : -1;
  const guide = boundary < 0 ? text : text.slice(boundary + HOOK_GUIDE_SEPARATOR.length);
  return guide.match(/^hook\.json[:：].*[/\\]ambient-hooks[/\\][^/\\\r\n]+[/\\]([\w-]{1,64})[/\\]hook\.json[ \t]*$/m)?.[1];
}

export function ambientHookSummary(text: string, truncatedTitle = false) {
  if (!text.startsWith(HOOK_MESSAGE_PREFIX)) return text;
  const end = text.lastIndexOf(HOOK_GUIDE_SEPARATOR);
  // A bounded sidebar title may stop before the definition path. Only full
  // messages used for replay and editing require the actual Hook identifier.
  if (end < 0 || (!truncatedTitle && !authoredHookId(text))) return text;
  return text.slice(0, end);
}

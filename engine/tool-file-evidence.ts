import type { ExtensionAPI } from './pi-compat.ts';
type EvidenceUI = { confirm(title: string, message: string, options: { timeout: number }): Promise<boolean> };

// The pinned Pi RPC transport exposes an awaitable request/response through
// extension UI. The backend handles this private title before forwarding UI
// requests. File contents stay on the backend side of the pipe.
const TITLE = 'pi-n:tool-file-evidence:v1';
const MAX_REQUEST_CHARS = 64 * 1024;

async function observe(ui: EvidenceUI, request: string): Promise<boolean> {
  try {
    return await ui.confirm(TITLE, request, { timeout: 1_000 });
  } catch {
    return false;
  }
}

function discard(ui: EvidenceUI, id: string) {
  void observe(ui, JSON.stringify({ phase: 'discard', id }));
}

export function registerToolFileEvidence(pi: ExtensionAPI) {
  if (process.env.PI_N_MODE !== 'node' || process.env.PI_N_EXECUTION_KIND !== 'source') return;

  const pending = new Set<string>();
  pi.on('tool_call', async (event, ctx) => {
    if (ctx.mode !== 'rpc' || !['bash', 'write', 'edit'].includes(event.toolName)) return;
    const args = event.toolName === 'bash' ? { command: event.input.command } : { path: event.input.path };
    const request = JSON.stringify({ phase: 'begin', id: event.toolCallId, tool: event.toolName, args });
    if (request.length <= MAX_REQUEST_CHARS) {
      if (await observe(ctx.ui, request)) pending.add(event.toolCallId);
      else discard(ctx.ui, event.toolCallId);
    }
  });
  pi.on('tool_result', async (event, ctx) => {
    if (ctx.mode !== 'rpc' || !pending.delete(event.toolCallId)) return;
    // A launch receipt precedes the write. The RPC owner closes the same
    // observation when it receives the completion or stop notification.
    if (event.toolName === 'bash' && (event.details as { piNBackgroundPending?: boolean } | undefined)?.piNBackgroundPending) return;
    const request = JSON.stringify({ phase: 'finish', id: event.toolCallId });
    if (!await observe(ctx.ui, request)) discard(ctx.ui, event.toolCallId);
  });
}

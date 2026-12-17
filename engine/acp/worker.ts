// A Direct RPC process owns exactly one cwd, extension registry and session.
// ACP itself lives in the parent: Pi output and extension logs never share its stdout.
import type { McpServer } from '@agentclientprotocol/sdk';
import { resolveAgentDir } from '../agent-dir.mjs';
import { executionResources } from '../global-extensions.ts';
import { controlLine } from '../prepared-host.ts';
import { createBashTimeoutBridge, runPiCli, validateMcpServerConfig,
  type InlineExtension } from '../pi-compat.ts';

function literalValues(entries: { name: string; value: string }[]) {
  // Pi's mcp.json syntax can execute !commands or expand ${VAR}. ACP sends literals.
  return Object.fromEntries(entries.map(({ name, value }) => [name,
    value.replaceAll('$', () => '$$').replace(/^!/, () => '$!')]));
}

function clientServer(server: McpServer) {
  const raw = 'command' in server
    ? { command: server.command, args: server.args, env: literalValues(server.env) }
    : server.type === 'http' ? { url: server.url, headers: literalValues(server.headers) } : null;
  if (!raw) throw new Error('Unsupported ACP MCP transport');
  const config = validateMcpServerConfig(server.name, { ...raw, exposure: 'direct' });
  if (typeof config === 'string') throw new Error(`Invalid ACP MCP server: ${server.name}`);
  return { name: server.name, config };
}

export async function runAcpWorker(args: string[]) {
  // Consume only the bootstrap frame; Pi owns every subsequent byte. In particular,
  // never put a T3 MCP session bearer in argv, settings.json or mcp.json.
  const line = await controlLine();
  if (line === null) return;
  const servers = (JSON.parse(line) as McpServer[]).map(clientServer);
  const policy: InlineExtension = {
    name: 'pi-n-acp',
    factory(pi) {
      pi.on('session_start', (_event, ctx) => {
        ctx.ui.setStatus('pi-n:acp:policy', 'ready');
        ctx.ui.setStatus('pi-n:acp:rss', String(process.memoryUsage.rss()));
      });
      pi.on('agent_settled', (_event, ctx) => ctx.ui.setStatus('pi-n:acp:rss', String(process.memoryUsage.rss())));
      pi.on('tool_call', async ({ toolName, toolCallId, input }, ctx) => {
        if (toolName === 'read') return;
        const request = JSON.stringify({ toolCallId, toolName, input });
        const allowed = await ctx.ui.confirm('pi-n:acp:permission', request, { signal: ctx.signal });
        if (!allowed || ctx.signal?.aborted) return { block: true, reason: 'Permission denied by the ACP client.' };
      });
    },
  };
  // A background wake after session/prompt has replied has no owner in ACP v1.
  // Use the existing foreground-only timeout policy without changing user settings.
  const resources = await executionResources(args, resolveAgentDir(), 'node', {
    role: 'direct', bridge: createBashTimeoutBridge('node'), search: undefined, timeout: undefined,
  });
  // MCP registration errors must never prevent the approval hook from loading.
  const extensions = [...resources.extensionFactories, policy];
  if (servers.length) extensions.push({ name: 'pi-n-acp-mcp', factory(pi) {
    for (const { name, config } of servers) pi.registerMcpServer(name, config);
  } });
  await runPiCli(resources.args, { extensionFactories: extensions });
}

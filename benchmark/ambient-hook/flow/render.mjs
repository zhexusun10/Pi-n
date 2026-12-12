// Use the product renderer unmodified for A. For C change only the zh import.
import { createServer } from 'vite';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { text } from 'node:stream/consumers';

const { arm, description, destination } = JSON.parse(await text(process.stdin));
if (!['A', 'C'].includes(arm)) throw Error('unknown guide');
const guide = await readFile(new URL('./flow.zh.txt', import.meta.url), 'utf8');
let replaced = false;
const server = await createServer({
  root: fileURLToPath(new URL('../../../', import.meta.url)), configFile: false, logLevel: 'silent',
  optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null },
  plugins: arm === 'A' ? [] : [{
    name: 'hook-event-flow', enforce: 'pre', load(id) {
      if (!id.endsWith('/ambientHook.zh.txt?raw')) return;
      replaced = true;
      return `export default ${JSON.stringify(guide)}`;
    },
  }],
});
try {
  const { ambientHookPrompt } = await server.ssrLoadModule('/src/services/ambientHook.ts');
  const message = ambientHookPrompt(destination, { description }, 'zh-CN');
  if (replaced !== (arm === 'C') || !message.startsWith(`Ambient Hook · ${description}\n\n---\n\n`)
    || !message.includes(`hook.json：${destination.definitionPath}`)) throw Error('incorrect entry or guide');
  process.stdout.write(message);
} finally { await server.close(); }

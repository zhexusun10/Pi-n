// Exercise the actual natural-language form, including the separate writer path.
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import { text } from 'node:stream/consumers';

const { guide, destination, form } = JSON.parse(await text(process.stdin));
let replaced = false;
const server = await createServer({
  root: fileURLToPath(new URL('../../../', import.meta.url)), configFile: false, logLevel: 'silent',
  optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null },
  plugins: guide ? [{
    name: 'final-guide', enforce: 'pre', load(id) {
      if (!id.endsWith('/ambientHook.zh.txt?raw')) return;
      replaced = true;
      return `export default ${JSON.stringify(guide)}`;
    },
  }] : [],
});
try {
  const { ambientHookPrompt } = await server.ssrLoadModule('/src/services/ambientHook.ts');
  const message = ambientHookPrompt(destination, form, 'zh-CN');
  if (replaced !== !!guide || !message.startsWith(`Ambient Hook · ${form.description}\n`)
    || !message.includes(`hook.json：${destination.definitionPath}`)) throw Error('incorrect entry or guide');
  process.stdout.write(message);
} finally { await server.close(); }

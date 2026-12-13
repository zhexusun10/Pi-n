// Inject the frozen form at the product module path, so relative imports and Vite raw files stay real.
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import { readFile } from 'node:fs/promises';
import { text } from 'node:stream/consumers';

const { destination, form, guide, optional, product } = JSON.parse(await text(process.stdin));
const source = await readFile(new URL('renderer.ts.txt', import.meta.url), 'utf8');
const server = await createServer({
  root: fileURLToPath(new URL('../../../', import.meta.url)), configFile: false, logLevel: 'silent',
  optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null },
  plugins: product ? [] : [{
    name: 'frozen-form', enforce: 'pre',
    load(id) {
      if (id.endsWith('/services/ambientHook.ts')) return source;
      if (id.endsWith('/ambientHook.zh.txt?raw')) return 'export default ' + JSON.stringify(guide);
    },
  }],
});
try {
  const { ambientHookPrompt } = await server.ssrLoadModule('/src/services/ambientHook.ts');
  const message = ambientHookPrompt(destination, form, 'zh-CN');
  const at = message.lastIndexOf('\n\n---\n\n');
  const prefix = message.slice(0,at);
  let body = message.slice(at);
  const instruction = '写完后运行以下命令检查配置，按错误提示修正并重查：';
  if (!destination.checkCommand || !body.includes(instruction+'\n'+destination.checkCommand)
      || !body.includes('hook.json：'+destination.definitionPath) || at<0) throw Error('Unexpected draft or renderer');
  if (optional) body=body.replace(instruction, '写完后检查配置，按错误提示修正并重查。可用以下命令：');
  process.stdout.write(prefix+body);
} finally {await server.close();}

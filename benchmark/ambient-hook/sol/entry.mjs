// Change only the real product entry point. Never reconstruct a prompt from a copy.
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import { text } from 'node:stream/consumers';
const {destination, form} = JSON.parse(await text(process.stdin));
const vite = await createServer({
  root: fileURLToPath(new URL('../../../', import.meta.url)), configFile: false, logLevel: 'silent',
  optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null },
});
try {
  const {ambientHookTemplate, ambientHookPrompt} = await vite.ssrLoadModule('/src/services/ambientHook.ts');
  const request = `触发条件：${form.trigger}\n执行内容：${form.work}\n目标对话：${form.target}`;
  const slash = ambientHookTemplate(destination, request, 'zh-CN').split('\n').slice(1).join('\n');
  const dialog = ambientHookPrompt(destination, form, 'zh-CN');
  process.stdout.write(JSON.stringify({slash, dialog}));
} finally { await vite.close(); }

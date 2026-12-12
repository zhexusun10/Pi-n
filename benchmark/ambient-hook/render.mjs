// Exercise the real composer renderer, with only the frozen Chinese text swapped.
import { createServer } from 'vite';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { stdin, stdout } from 'node:process';
import { text } from 'node:stream/consumers';

export async function render(destination, request, file) {
  const candidate = file && await readFile(new URL(file, import.meta.url), 'utf8');
  let injected = false;
  const server = await createServer({
    root: fileURLToPath(new URL('../../', import.meta.url)), configFile: false, logLevel: 'silent',
    optimizeDeps: { noDiscovery: true, include: [] }, server: { middlewareMode: true, hmr: false, watch: null },
    plugins: candidate ? [{name: 'hook-bench-text', enforce: 'pre', load(id) {
      if (!id.endsWith('/ambientHook.zh.txt?raw')) return;
      injected = true;
      return `export default ${JSON.stringify(candidate)}`;
    }}] : [],
  });
  try {
    const { ambientHookTemplate } = await server.ssrLoadModule('/src/services/ambientHook.ts');
    if (candidate && !injected) throw Error('Candidate not loaded');
    return ambientHookTemplate(destination, request, 'zh-CN').split('\n').slice(1).join('\n');
  } finally { await server.close(); }
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const {destination, request, file} = JSON.parse(await text(stdin));
  stdout.write(await render(destination, request, file));
}

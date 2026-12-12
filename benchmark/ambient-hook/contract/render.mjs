// Same live natural-language renderer for both arms. The only substitution is
// the Chinese guide, never the description, target or backend-generated context.
import { createServer } from 'vite';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { text } from 'node:stream/consumers';

const {destination, description, arm} = JSON.parse(await text(process.stdin));
const root = fileURLToPath(new URL('../../../', import.meta.url));
const candidate = {A: 's2.zh.txt', B: 'interface.zh.txt'}[arm];
const body = await readFile(new URL(candidate,import.meta.url),'utf8');
let loaded = false;
const server = await createServer({root, configFile:false,logLevel:'silent',
  optimizeDeps:{noDiscovery:true,include:[]},server:{middlewareMode:true,hmr:false,watch:null},
  plugins:[{name:'contract-text',enforce:'pre',load(id){
    if (!id.endsWith('/ambientHook.zh.txt?raw')) return;
    loaded=true;
    return `export default ${JSON.stringify(body)}`;
  }}],
});
try {
  const {ambientHookPrompt} = await server.ssrLoadModule('/src/services/ambientHook.ts');
  if (!loaded) throw Error('frozen candidate not loaded');
  const prompt = ambientHookPrompt(destination,{description,target:''},'zh-CN');
  if (!prompt.startsWith(`Ambient Hook · ${description}\n\n---\n\n`) || !prompt.includes(destination.definitionPath))
    throw Error('incorrect natural-language entry');
  process.stdout.write(prompt);
} finally {await server.close();}

// These packages are installed at the Pi^n root, not by pi:setup.
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

// Until the next npm release, the reviewed commit and registry package both
// report 1.0.7. Check the changed runtime files to detect stale installations
// even in desktop and Graph copies without npm's hidden lockfile.
export const searchSnapshot = 'https://codeload.github.com/zhexusun10/pi-better-web-search/tar.gz/61290115c5a0a6093de7c626d5388b79cb007ef7';
function matchesSearchSnapshot(directory) {
  const hash = createHash('sha256');
  for (const path of ['extensions/index.ts', 'lib/format.ts', 'lib/schema.ts', 'lib/truncate-json.ts']) {
    hash.update(readFileSync(join(directory, path)));
  }
  return hash.digest('hex') === 'f511695402f8fc24c038785f61ab6a64ef549c0b9d0aceec9027a121b3776e42';
}

export const bundledExtensions = [
  { name: 'pi-trim', entry: 'extensions/index.ts' },
  { name: 'pi-continuity', entry: 'extensions/index.ts' },
  { name: 'pi-goal-rail', entry: 'extensions/index.ts' },
  { name: 'pi-simple-timeout', entry: 'extensions/index.ts' },
  { name: 'pi-better-web-search', entry: 'extensions/index.ts' },
];
export const bundledExtensionNames = bundledExtensions.map(extension => extension.name);
// Only the public ACP launcher needs these, not private Graph workspace copies.
export const acpPackages = ['@agentclientprotocol/sdk', 'zod'];

export function missingBundledExtensions(root) {
  const project = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
  return bundledExtensions.filter(({ name, entry }) => {
    const directory = join(root, 'node_modules', name);
    try {
      const installed = JSON.parse(readFileSync(join(directory, 'package.json'), 'utf8'));
      if (installed.name !== name || !existsSync(join(directory, entry))) return true;
      const spec = project.dependencies[name];
      if (name === 'pi-better-web-search' && spec === searchSnapshot) {
        return installed.version !== '1.0.7' || !matchesSearchSnapshot(directory);
      }
      return installed.version !== spec;
    } catch {
      return true;
    }
  }).map(({ name }) => name);
}

export function verifyBundledExtensions(root) {
  const missing = missingBundledExtensions(root);
  if (missing.length) {
    throw new Error(`Bundled Pi extensions are missing or outdated (${missing.join(', ')}); run npm ci --ignore-scripts in ${root}, then restart Pi^n`);
  }
}

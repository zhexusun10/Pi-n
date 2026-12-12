import { readFileSync } from 'node:fs';
import { join } from 'node:path';

export const compactBashOutputId = 'pi-n:compact-bash-output';
export const fastId = 'pi-n:fast';

export function readExtensionPreferences(directory) {
  try {
    return JSON.parse(readFileSync(join(directory, 'extensions.json'), 'utf8').replace(/^\uFEFF/, ''));
  } catch (error) {
    if (error.code === 'ENOENT') return { overrides: {} };
    throw error;
  }
}

export function compactBashOutputEnabled(preferences) {
  return preferences?.overrides?.[compactBashOutputId] !== false;
}

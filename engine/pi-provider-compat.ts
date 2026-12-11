// Narrow binding to the pinned Pi provider runtime. Import its defining
// module, not the coding-agent SDK barrel: catalog/readiness need no Agent
// sessions, CLI, TUI, tools, or extension loading. Keep these upstream paths
// here so a Pi upgrade can verify both bindings independently.
import { clampThinkingLevel, getSupportedThinkingLevels, type Api, type Model, type ModelThinkingLevel } from '../pi/packages/ai/src/index.ts';
import { ModelConfig } from '../pi/packages/coding-agent/src/core/model-config.ts';
import { ModelRuntime } from '../pi/packages/coding-agent/src/core/model-runtime.ts';
import { stripJsonComments } from '../pi/packages/coding-agent/src/utils/json.ts';
import { resolveAgentDir } from './agent-dir.mjs';
import { overlayRuntimeOptions } from './model-config-overlay.mjs';

export { ModelRuntime };

// This is the protocol vocabulary, not a list of levels every model supports.
const thinkingLevels: ModelThinkingLevel[] = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
export function getModelThinkingCapabilities(model: Model<Api>) {
  const supported = getSupportedThinkingLevels(model);
  const fallbacks: Partial<Record<ModelThinkingLevel, ModelThinkingLevel>> = {};
  for (const level of thinkingLevels) {
    if (!supported.includes(level)) fallbacks[level] = clampThinkingLevel(model, level);
  }
  return { thinkingLevels: supported, thinkingLevelFallbacks: fallbacks };
}

const parseModels = (content: string) => JSON.parse(stripJsonComments(content.replace(/^\uFEFF/, '')));
export function modelRuntimeOptions(options: Parameters<typeof ModelRuntime.create>[0] = {}) {
  return overlayRuntimeOptions(options, resolveAgentDir(), parseModels, async (path: string) => !(await ModelConfig.load(path)).getError());
}

export async function getProviderDeviceId() {
  const { SettingsManager } = await import('../pi/packages/coding-agent/src/core/settings-manager.ts');
  return SettingsManager.create(process.cwd()).getOrCreateDeviceId();
}

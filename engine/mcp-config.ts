import { existsSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { samePath } from './path-identity.mjs';
import { CONFIG_DIR_NAME, loadMcpConfig, mcpNamespace, validateMcpServerConfig,
  type LoadedMcpConfig, type McpServerEntry } from './pi-compat.ts';

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

// Apply the session's policy to a copy after merging all trusted overrides.
export function withoutCodemode(config: McpServerEntry['config']): McpServerEntry['config'] {
  const result = { ...config };
  if (!result.exposure || result.exposure === 'codemode') result.exposure = 'deferred';
  if (result.toolExposure) {
    result.toolExposure = { ...result.toolExposure };
    for (const [name, exposure] of Object.entries(result.toolExposure)) {
      if (exposure === 'codemode') result.toolExposure[name] = 'deferred';
    }
  }
  return result;
}

export function loadPiNMcpConfig(options: {
  globalDir: string; agentDir: string; cwd: string; projectTrusted: boolean; disableCodemode?: boolean;
}, onAccepted?: (entry: McpServerEntry) => void): LoadedMcpConfig {
  const servers = new Map<string, McpServerEntry>();
  const errors: string[] = [];
  let autoEnableCodemode: boolean | undefined;
  const add = (entry: McpServerEntry) => {
    const clash = [...servers.keys()].find(name => name !== entry.name && mcpNamespace(name) === mcpNamespace(entry.name));
    if (clash) errors.push(`${entry.source}: server "${entry.name}" conflicts with "${clash}"`);
    else {
      servers.set(entry.name, entry);
      onAccepted?.(entry);
    }
  };
  const directories = samePath(options.globalDir, options.agentDir)
    ? [resolve(options.agentDir)]
    : [resolve(options.globalDir), resolve(options.agentDir)];
  for (const agentDir of directories) {
    const loaded = loadMcpConfig({ agentDir, cwd: options.cwd, projectTrusted: false });
    errors.push(...loaded.errors);
    if (loaded.autoEnableCodemode !== undefined) autoEnableCodemode = loaded.autoEnableCodemode;
    for (const entry of loaded.servers) add(entry);
  }
  const projectConfig = options.projectTrusted ? join(options.cwd, CONFIG_DIR_NAME, 'mcp.json') : undefined;
  if (projectConfig && existsSync(projectConfig)) {
    let parsed: unknown;
    try { parsed = JSON.parse(readFileSync(projectConfig, 'utf8').replace(/^\uFEFF/, '')); }
    catch (error) { errors.push(`${projectConfig}: ${error instanceof Error ? error.message : String(error)}`); }
    if (parsed !== undefined) {
      if (!isRecord(parsed) || (parsed.mcpServers !== undefined && !isRecord(parsed.mcpServers))) {
        errors.push(`${projectConfig}: expected an object with an "mcpServers" object`);
      } else {
        if (typeof parsed.autoEnableCodemode === 'boolean') autoEnableCodemode = parsed.autoEnableCodemode;
        else if (parsed.autoEnableCodemode !== undefined) errors.push(`${projectConfig}: autoEnableCodemode must be a boolean`);
        for (const [name, value] of Object.entries(parsed.mcpServers ?? {})) {
          const override = isRecord(value) && value.command === undefined && value.url === undefined && value.type === undefined;
          const base = servers.get(name);
          if (override && !base) {
            errors.push(`${projectConfig}: server "${name}" needs "command" or "url", or a global server to override`);
            continue;
          }
          if (override && Object.keys(value).some(key => !['enabled', 'exposure', 'toolExposure'].includes(key))) {
            errors.push(`${projectConfig}: server "${name}": an override can only set enabled, exposure, toolExposure`);
            continue;
          }
          const config = validateMcpServerConfig(name, override ? { ...base!.config, ...value } : value);
          if (typeof config === 'string') {
            errors.push(`${projectConfig}: ${config}`);
          } else if (!override && 'url' in config && config.auth) {
            errors.push(`${projectConfig}: server "${name}": auth is only allowed in the global mcp.json`);
          } else {
            add(override ? { ...base!, config, override: projectConfig } : { name, config, source: projectConfig, scope: 'project' });
          }
        }
      }
    }
  }
  if (options.disableCodemode) {
    autoEnableCodemode = false;
    for (const entry of servers.values()) entry.config = withoutCodemode(entry.config);
  }
  return {
    servers: [...servers.values()], errors,
    ...(autoEnableCodemode === undefined ? {} : { autoEnableCodemode }),
    ...(projectConfig ? { projectConfig } : {}),
  };
}

// Preview the Direct session's configured servers without connecting to them.
// Only names, contributing scopes, enablement and an error count cross the UI boundary.
export function projectMcpCatalog(globalDir: string, agentDir: string, repository: string) {
  type Scope = 'global' | 'dedicated' | 'project';
  const sources = new Map<string, Scope[]>();
  const config = loadPiNMcpConfig({ globalDir, agentDir, cwd: repository, projectTrusted: true }, entry => {
    const scope = entry.override || entry.scope === 'project' ? 'project'
      : samePath(entry.source, join(globalDir, 'mcp.json')) ? 'global' : 'dedicated';
    const prior = sources.get(entry.name) ?? [];
    if (!prior.includes(scope)) prior.push(scope);
    sources.set(entry.name, prior);
  });
  return {
    servers: config.servers.map(entry => ({
      name: entry.name, enabled: entry.config.enabled !== false, sources: sources.get(entry.name)!,
    })).sort((a, b) => a.name.localeCompare(b.name)),
    errorCount: config.errors.length,
  };
}

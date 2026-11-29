import { mkdir, open, writeFile } from 'node:fs/promises';
import { isAbsolute, resolve } from 'node:path';
import {
  isCaseInsensitive,
  mapPhysicalPath,
  msysHostInput,
  resolveSourceCaseInsensitive,
  toHostInput,
} from './path-identity.mjs';
import {
  resolveToCwd,
  createReadToolDefinition,
  createWriteToolDefinition,
  createEditToolDefinition,
  type ExtensionAPI,
} from './pi-compat.ts';

export type CaseSensitivityOptions = {
  workspaceCaseInsensitive?: boolean;
  sourceCaseInsensitive?: boolean;
};

// Backend supplies the roots; tool input cannot choose an execution. This is an
// explicit file-tool adapter, not a process-wide namespace or security boundary.
export function workspacePathMapper(
  workspace: string,
  project: string,
  alias = project,
  options: CaseSensitivityOptions = {},
) {
  // Normalize extended/MSYS spellings once; tool input and roots then share the
  // same host-form comparison space.
  const hostWorkspace = toHostInput(workspace);
  const hostProject = toHostInput(project);
  const hostAlias = toHostInput(alias);
  if (![hostWorkspace, hostProject, hostAlias].every(isAbsolute)) throw new Error('Execution roots must be absolute');
  const roots = [...new Set([resolve(hostProject), resolve(hostAlias)])].sort((a, b) => b.length - a.length);
  const mappedWorkspace = resolve(hostWorkspace);
  const workspaceCaseInsensitive = options.workspaceCaseInsensitive ?? isCaseInsensitive(mappedWorkspace);
  const sourceCaseInsensitive = resolveSourceCaseInsensitive(workspaceCaseInsensitive, options.sourceCaseInsensitive);
  return (input: string) => {
    if (typeof input !== 'string' || !input || input.includes('\0')) throw new Error('Invalid file path');
    // Accept file URLs, /c/... and registered Git Bash mounts such as /tmp
    // before Pi resolves the value against the workspace.
    const path = resolveToCwd(toHostInput(msysHostInput(input)), mappedWorkspace);
    return mapPhysicalPath(path, mappedWorkspace, roots, workspaceCaseInsensitive, sourceCaseInsensitive);
  };
}

export function createTrackedWriteToolDefinition(cwd: string) {
  const base = createWriteToolDefinition(cwd);
  return {
    ...base,
    async execute(...args: Parameters<typeof base.execute>) {
      let created = false;
      const tool = createWriteToolDefinition(cwd, { operations: {
        mkdir: async dir => { await mkdir(dir, { recursive: true }); },
        writeFile: async (path, content) => {
          // Exclusive creation establishes which call created the file, even
          // when another process writes to the same path concurrently.
          const file = await open(path, 'wx').catch(() => undefined);
          if (!file) {
            await writeFile(path, content, 'utf8');
            return;
          }
          try {
            await file.writeFile(content, 'utf8');
          } finally {
            await file.close();
          }
          created = true;
        },
      } });
      const result = await tool.execute(...args);
      return { ...result, details: { piNCreatedFile: created } };
    },
  };
}

export function registerWorkspaceTools(
  pi: ExtensionAPI,
  workspace: string,
  project: string,
  alias = project,
  view: (value: any) => any = value => value,
  names?: readonly string[],
  workspaceGetter: () => string = () => workspace,
  options: CaseSensitivityOptions = {},
) {
  let cachedWorkspace: string | undefined;
  let cachedMapper: ((input: string) => string) | undefined;
  const physical = (input: string) => {
    const current = workspaceGetter();
    if (!cachedMapper || current !== cachedWorkspace) {
      cachedWorkspace = current;
      cachedMapper = workspacePathMapper(current, project, alias, options);
    }
    return cachedMapper(input);
  };
  // ls/find/grep are deliberately absent for every project and role: search and
  // listing go through Bash, so the model-facing tool surface stays read/write/edit.
  for (const factory of [createReadToolDefinition, createTrackedWriteToolDefinition, createEditToolDefinition]) {
    const tool = factory(workspace);
    if (names && !names.includes(tool.name)) continue;
    pi.registerTool({
      ...tool,
      async execute(id: string, params: any, signal?: AbortSignal, update?: any, ctx?: any) {
        if (signal?.aborted) throw new Error('Operation aborted');
        const currentWorkspace = workspaceGetter();
        const mapped = { ...params, path: physical(params?.path ?? '.') };
        // Mapping before native path resolution also covers Pi's own read
        // existence/Unicode checks. Native results stay intact.
        try {
          return view(await (tool.execute as any)(id, mapped, signal,
            update ? (value: any) => update(view(value)) : undefined,
            ctx ? { ...ctx, cwd: currentWorkspace } : ctx));
        } catch (error) {
          if (error instanceof Error) error.message = view(error.message);
          throw error;
        }
      },
    } as any);
  }
}

import { readFileSync, realpathSync } from 'node:fs';
import { createWorkspacePaths } from './workspace-paths.mjs';
import { rebindWorkspaceEnvironment, restoreSourceWorkspaceEnvironment } from './launch-binding.mjs';
import { samePath } from './path-identity.mjs';

export type WorkspaceTarget = {
  requestedNode: string;
  actualNode: string;
  executionId: string;
  workspace: string;
  runtimeEnvironment?: Record<string, string>;
  sourceEnvironment?: Record<string, string | null>;
  redirected?: boolean;
  isSource?: boolean;
};

type WorkspaceCatalog = {
  targets: Record<string, WorkspaceTarget>;
  unavailable: Record<string, string>;
  runReason?: string;
};

type WorkspaceState = {
  workspace: string;
  project: string;
  alias: string;
  paths: ReturnType<typeof createWorkspacePaths>;
};

export type SwitchWorkspaceOutcome =
  | {
      ok: true;
      alreadyThere: boolean;
      requestedId: string;
      actualId: string;
      workspace: string;
      redirected: boolean;
      message: string;
    }
  | {
      ok: false;
      requestedId: string;
      message: string;
    };

let state: WorkspaceState | undefined;
let targetFile: string | undefined;
let catalog: WorkspaceCatalog = { targets: {}, unavailable: {} };
let targets = new Map<string, WorkspaceTarget>();
let grantedRoots: string[] = [];
const listeners = new Set<(state: WorkspaceState, target: WorkspaceTarget) => void>();

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function workspaceRoots(current: Map<string, WorkspaceTarget>): string[] {
  return [...new Set([...grantedRoots, ...[...current.values()].map(target => target.workspace).filter(Boolean)])];
}

function parseWorkspaceCatalog(raw: string): WorkspaceCatalog {
  const parsed: unknown = JSON.parse(raw.replace(/^\uFEFF/, ''));
  if (!isPlainObject(parsed)) {
    throw new Error('Invalid Planner workspace targets');
  }
  if (parsed.__piNWorkspaceCatalog === 1) {
    if (!isPlainObject(parsed.targets)) {
      throw new Error('Invalid Planner workspace targets');
    }
    const unavailable: Record<string, string> = {};
    if (isPlainObject(parsed.unavailable)) {
      for (const [key, value] of Object.entries(parsed.unavailable)) {
        if (typeof value === 'string') unavailable[key] = value;
      }
    }
    return {
      targets: parsed.targets as Record<string, WorkspaceTarget>,
      unavailable,
      ...(typeof parsed.runReason === 'string' && parsed.runReason ? { runReason: parsed.runReason } : {}),
    };
  }
  return {
    targets: parsed as Record<string, WorkspaceTarget>,
    unavailable: {},
  };
}

export function configurePlannerWorkspace(
  workspace: string,
  project: string,
  alias: string,
  rawTargets = process.env.PI_N_PLANNER_WORKSPACES || '{}',
) {
  catalog = parseWorkspaceCatalog(rawTargets);
  targetFile = process.env.PI_N_PLANNER_WORKSPACES_FILE;
  targets = new Map(Object.entries(catalog.targets));
  listeners.clear();
  const initial = realpathSync.native(workspace);
  const projectReal = realpathSync.native(project);
  grantedRoots = [initial];
  state = {
    workspace: initial,
    project: projectReal,
    alias,
    paths: createWorkspacePaths(initial, projectReal, alias, workspaceRoots(targets)),
  };
}

export function onPlannerWorkspaceChanged(listener: (state: WorkspaceState, target: WorkspaceTarget) => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function plannerWorkspaceState(): WorkspaceState {
  if (!state) throw new Error('Planner workspace switching is unavailable');
  return state;
}

function formatAvailableWorkspaces(current: WorkspaceCatalog, currentState: WorkspaceState): string {
  const ids = Object.keys(current.targets).filter(id => id !== 'source').sort();
  if (Object.hasOwn(current.targets, 'source') || samePath(currentState.workspace, currentState.project)) {
    ids.push('source');
  }
  if (ids.length === 0) return '';
  return `\nAvailable workspaces: ${ids.map(id => JSON.stringify(id)).join(', ')}.`;
}

export function trySwitchPlannerWorkspace(requestedNode: string): SwitchWorkspaceOutcome {
  if (!state) {
    return {
      ok: false,
      requestedId: requestedNode,
      message: 'Cannot switch workspace: Planner workspace state is not initialized.',
    };
  }
  const current = targetFile
    ? parseWorkspaceCatalog(readFileSync(targetFile, 'utf8'))
    : catalog;

  if (requestedNode === 'source') {
    const sourceTarget = Object.hasOwn(current.targets, 'source') ? current.targets.source : undefined;
    if (samePath(state.workspace, state.project)) {
      return {
        ok: true,
        alreadyThere: true,
        requestedId: 'source',
        actualId: 'source',
        workspace: state.workspace,
        redirected: false,
        message: 'Already at the source workspace.',
      };
    }
    if (!sourceTarget) {
      return {
        ok: false,
        requestedId: 'source',
        message: 'Cannot switch to "source": the source workspace is not accessible from this isolated turn.',
      };
    }
    const workspace = realpathSync.native(sourceTarget.workspace);
    restoreSourceWorkspaceEnvironment(workspace, sourceTarget.sourceEnvironment);
    catalog = current;
    targets = new Map(Object.entries(current.targets));
    state = {
      ...state,
      workspace,
      paths: createWorkspacePaths(workspace, state.project, state.alias, workspaceRoots(targets)),
    };
    const resolved: WorkspaceTarget = { ...sourceTarget, workspace, isSource: true };
    for (const listener of listeners) listener(state, resolved);
    return {
      ok: true,
      alreadyThere: false,
      requestedId: 'source',
      actualId: 'source',
      workspace,
      redirected: false,
      message: 'Switched to the source workspace.',
    };
  }

  // Arbitrary node IDs may match Object.prototype keys; only backend entries count.
  const target = Object.hasOwn(current.targets, requestedNode) ? current.targets[requestedNode] : undefined;
  if (!target) {
    let reason: string;
    if (Object.hasOwn(current.unavailable, requestedNode)) {
      reason = current.unavailable[requestedNode];
    } else if (current.runReason) {
      reason = current.runReason;
    } else if (Object.keys(current.targets).filter(id => id !== 'source').length === 0) {
      reason = 'no isolated node workspaces are available in this turn';
    } else {
      reason = `node ${JSON.stringify(requestedNode)} does not exist in the current executing graph (newly added draft nodes have no workspace until committed and started)`;
    }
    const availableHint = current.runReason ? '' : formatAvailableWorkspaces(current, state);
    return {
      ok: false,
      requestedId: requestedNode,
      message: `Cannot switch to node ${JSON.stringify(requestedNode)}: ${reason}.${availableHint}`,
    };
  }

  const workspace = realpathSync.native(target.workspace);
  const alreadyThere = samePath(workspace, state.workspace);
  if (!alreadyThere) {
    if (process.env.PI_N_EXECUTION_KIND === 'graph' && !target.isSource) {
      // Native launch grants cover these exact backend targets. Both the process
      // cwd (extensions/subprocesses) and managed Bash state follow the new slot.
      rebindWorkspaceEnvironment(target.runtimeEnvironment, workspace);
    } else if (target.runtimeEnvironment && !target.isSource) {
      rebindWorkspaceEnvironment(target.runtimeEnvironment, workspace);
    } else {
      process.chdir(workspace);
    }
  }
  catalog = current;
  targets = new Map(Object.entries(current.targets));
  state = {
    ...state,
    workspace,
    paths: createWorkspacePaths(workspace, state.project, state.alias, workspaceRoots(targets)),
  };
  const resolved: WorkspaceTarget = { ...target, workspace };
  for (const listener of listeners) listener(state, resolved);

  let message: string;
  if (target.redirected) {
    message = alreadyThere
      ? `Already at node ${JSON.stringify(target.actualNode)}'s workspace (node ${JSON.stringify(requestedNode)}'s workspace was inherited and modified by ${JSON.stringify(target.actualNode)}).`
      : `Switched to node ${JSON.stringify(target.actualNode)}'s workspace (node ${JSON.stringify(requestedNode)}'s workspace was inherited and modified by ${JSON.stringify(target.actualNode)}; you are now at the latest downstream workspace state).`;
  } else {
    message = alreadyThere
      ? `Already at node ${JSON.stringify(target.actualNode)}'s workspace.`
      : `Switched to node ${JSON.stringify(target.actualNode)}'s workspace.`;
  }

  return {
    ok: true,
    alreadyThere,
    requestedId: requestedNode,
    actualId: target.actualNode,
    workspace,
    redirected: Boolean(target.redirected),
    message,
  };
}

export function switchPlannerWorkspace(requestedNode: string): WorkspaceTarget {
  const outcome = trySwitchPlannerWorkspace(requestedNode);
  if (!outcome.ok) throw new Error(outcome.message);
  return {
    requestedNode: outcome.requestedId,
    actualNode: outcome.actualId,
    executionId: targets.get(requestedNode)?.executionId ?? '',
    workspace: outcome.workspace,
    ...(outcome.redirected ? { redirected: true } : {}),
  };
}

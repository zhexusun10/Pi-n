import { readStorageJson, STORAGE_KEYS, writeStorageJson } from "../../services/appStorage";
import { normalizeWorkspaceRuns, workspaceKey, type WorkspaceRuns } from "../../services/workspaceConversations";
import type { PinDotColor, PlanMode } from "../../types";

export interface ConversationCache {
  workspaceRuns: WorkspaceRuns;
  workspaceRunOrder: WorkspaceRuns;
  runLastSentAt: Record<string, number>;
  archivedRuns: string[];
  pinnedRuns: Record<string, PinDotColor>;
  runLabels: Record<string, string>;
  runModes: Record<string, PlanMode>;
}

// Search can open before bootstrap. Preferences annotate its results but
// cannot establish ownership, create sidebar cards or start polling.
export function readConversationPreferences() {
  return {
    archivedRuns: readStorageJson(STORAGE_KEYS.archivedRuns) ?? [],
    pinnedRuns: readStorageJson(STORAGE_KEYS.pinnedRuns) ?? {},
  };
}

// Cached IDs only suppress re-entry animation after the index is validated.
export function initialRunIds(repository: string, archived: ReadonlySet<string>) {
  const ids = readStorageJson(STORAGE_KEYS.workspaceRuns)?.[workspaceKey(repository)] ?? [];
  return ids.filter(id => !archived.has(id));
}

// Read after bootstrap has installed the authoritative data path. Only an
// explicitly unavailable conversation may borrow its old owner and metadata.
export function readConversationCache(retainUnavailable: boolean): ConversationCache {
  return {
    workspaceRuns: retainUnavailable ? readStorageJson(STORAGE_KEYS.workspaceRuns) ?? {} : {},
    workspaceRunOrder: readStorageJson(STORAGE_KEYS.workspaceRunOrder) ?? {},
    runLastSentAt: readStorageJson(STORAGE_KEYS.runLastSentAt) ?? {},
    ...readConversationPreferences(),
    runLabels: retainUnavailable ? readStorageJson(STORAGE_KEYS.runLabels) ?? {} : {},
    runModes: retainUnavailable ? readStorageJson(STORAGE_KEYS.runModes) ?? {} : {},
  };
}

const persistedFields = [
  "workspaceRuns", "workspaceRunOrder", "runLastSentAt", "archivedRuns", "pinnedRuns", "runLabels", "runModes",
] as const;

export function persistConversationChanges(previous: ConversationCache, next: ConversationCache) {
  for (const field of persistedFields) {
    if (previous[field] === next[field]) continue;
    // The temporary card's label is the full prompt (also used for Copy),
    // not the bounded sidebar title. It must never enter the durable cache.
    if (field === "runLabels" || field === "runModes") {
      const entries = Object.entries(next[field]).filter(([id]) => !id.startsWith("pending-"));
      writeStorageJson(STORAGE_KEYS[field], Object.fromEntries(entries));
    } else if (field === "workspaceRuns") {
      writeStorageJson(STORAGE_KEYS.workspaceRuns, normalizeWorkspaceRuns(next.workspaceRuns));
    } else {
      writeStorageJson(STORAGE_KEYS[field], next[field]);
    }
  }
}

import type { ComposerDrafts } from "./composerDrafts";
import { decodeDraftTexts } from "./draftStorage";
import { workspaceKey } from "./workspaceConversations";

export const LANDING_GOAL_STORAGE_KEY = "pi_n_landing_goal_drafts";

export function landingDraftKey(repository?: string): string {
  return repository ? workspaceKey(repository) : "__unbound__";
}

const storageKey = (key: string) => `${LANDING_GOAL_STORAGE_KEY}:${key}`;
const unbound = landingDraftKey();

// Splitting the legacy record is best-effort. Near quota, the next copy may
// not fit even though shortening or deleting the original would succeed.
function draftStore(storage?: Storage, migrate = true) {
  const store = storage ?? localStorage;
  const raw = store.getItem(LANDING_GOAL_STORAGE_KEY);
  const legacy = raw === null ? null : decodeDraftTexts(raw);
  const persistLegacy = () => {
    if (legacy && Object.keys(legacy).length) store.setItem(LANDING_GOAL_STORAGE_KEY, JSON.stringify(legacy));
    else store.removeItem(LANDING_GOAL_STORAGE_KEY);
  };
  if (legacy && migrate) {
    const entries = Object.entries(legacy);
    for (const [key, value] of entries) {
      if (value.trim() && store.getItem(storageKey(key)) === null) {
        try { store.setItem(storageKey(key), value); }
        catch { continue; } // Leave this entry editable in place.
      }
      // A separate key always wins, including after a partial migration.
      delete legacy[key];
    }
    if (!entries.length || Object.keys(legacy).length < entries.length) persistLegacy();
  }
  return {
    get(key: string) {
      return store.getItem(storageKey(key)) ?? (legacy && Object.hasOwn(legacy, key) ? legacy[key] : null);
    },
    write(key: string, text: string | null, claimUnbound = false) {
      const inherited = claimUnbound && legacy && Object.hasOwn(legacy, unbound);
      if (legacy && (Object.hasOwn(legacy, key) || inherited)) {
        if (inherited) delete legacy[unbound];
        if (text === null) delete legacy[key];
        else legacy[key] = text;
        persistLegacy();
      } else if (text === null) store.removeItem(storageKey(key));
      else store.setItem(storageKey(key), text);
      if (claimUnbound && !inherited) store.removeItem(storageKey(unbound));
    },
    restore(key: string, text: string) {
      if (this.get(key) !== null) return;
      // A raw multiline draft can be much smaller than its JSON encoding.
      // Only fall back to the old map if a separate key would exceed quota.
      try { store.setItem(storageKey(key), text); }
      catch {
        if (legacy) {
          legacy[key] = text;
          persistLegacy();
        }
      }
    },
  };
}

export function loadLandingDraft(repository?: string, storage?: Storage): string {
  return openLandingDraft(repository, undefined, storage);
}

export function openLandingDraft(repository: string | undefined, composer?: ComposerDrafts, storage?: Storage): string {
  const key = landingDraftKey(repository);
  let text: string | null, inherited: string | null;
  try {
    const store = draftStore(storage, false);
    text = store.get(key);
    inherited = store.get(unbound);
  } catch { text = inherited = null; } // In-memory files can still be moved.
  if (text?.trim()) return text;
  if (!repository || composer?.attachment(key)) return "";

  // Files can move only once. Bind their text at the same time so switching
  // projects before the first edit cannot split the draft across composers.
  if (composer?.attachment(unbound)) {
    if (inherited?.trim()) saveLandingDraft(repository, inherited, storage);
    composer.moveAttachments(unbound, key);
  }
  return inherited?.trim() ? inherited : "";
}

export function saveLandingDraft(repository: string | undefined, text: string, storage?: Storage, previousText = text): boolean {
  try {
    const store = draftStore(storage);
    const key = landingDraftKey(repository);
    const value = text.trim() ? text : null;
    const claim = value !== null && !!repository && !store.get(key) && store.get(unbound) === previousText;
    store.write(key, value, claim);
    return true;
  } catch { return false; } // Storage can be full or blocked; keep editing in memory.
}

export function clearLandingDraft(repository?: string, storage?: Storage): void {
  saveLandingDraft(repository, "", storage);
}

/** Claim only the text displayed in this window, including an inherited draft.
 * A rejected submission can restore it until another window starts typing. */
export function takeLandingDraft(repository: string | undefined, text: string, storage?: Storage) {
  const key = landingDraftKey(repository);
  let claimed = false;
  try {
    const store = draftStore(storage);
    const source = store.get(key) ? key : unbound;
    if (text && store.get(source) === text) {
      store.write(source, null);
      claimed = true;
    }
  } catch { /* A failed read must not erase another window's draft. */ }
  return () => {
    if (!claimed) return;
    claimed = false;
    try {
      // Keep the space released by the claim for the rollback. Splitting
      // another project's text now could consume it in extra key prefixes.
      draftStore(storage, false).restore(key, text);
    } catch { /* The composer still owns its in-memory text. */ }
  };
}

/** Only the landing composer subscribes. Persist the first edit immediately,
 * then coalesce browser input in bounded windows. Native shutdown need not
 * deliver pagehide, so desktop edits always write through synchronously. */
export class LandingGoal {
  private text: string;
  private saved: string;
  private listeners = new Set<() => void>();
  private pending?: { repository: string; baseline: string; timer: ReturnType<typeof setTimeout> };

  constructor(repository: string) { this.saved = this.text = loadLandingDraft(repository); }
  getSnapshot = () => this.text;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  set = (text: string) => {
    this.flush();
    this.saved = text;
    this.publish(text);
  };
  private publish(text: string) {
    if (text === this.text) return;
    this.text = text;
    for (const listener of this.listeners) listener();
  }
  private save(repository: string, text: string) {
    if (saveLandingDraft(repository, text, undefined, this.saved)) this.saved = text;
  }
  private cancelPending() {
    clearTimeout(this.pending?.timer);
    this.pending = undefined;
  }
  flush = () => {
    const pending = this.pending;
    if (!pending) return;
    this.cancelPending();
    // A delayed write must not resurrect text claimed or replaced elsewhere.
    if (loadLandingDraft(pending.repository) === pending.baseline) {
      this.save(pending.repository, this.text);
    }
  };
  edit(repository: string, value: string, desktop: boolean) {
    if (this.pending && this.pending.repository !== repository) this.flush();
    const previous = this.text;
    if (previous === value) return;
    if (!value.trim()) {
      // A pending or quota-rejected edit never replaced the durable text.
      this.cancelPending();
      takeLandingDraft(repository, this.saved);
      this.saved = "";
    } else if (desktop || !previous.trim()) {
      this.save(repository, value);
    } else if (!this.pending) {
      this.pending = { repository, baseline: loadLandingDraft(repository), timer: setTimeout(this.flush, 150) };
    }
    this.publish(value);
  }
}

import type { ComposerDrafts } from "./composerDrafts";
import { loadDraftTexts, updateDraftTexts } from "./draftStorage";
import { workspaceKey } from "./workspaceConversations";

export const LANDING_GOAL_STORAGE_KEY = "pi_n_landing_goal_drafts";

export function landingDraftKey(repository?: string): string {
  return repository ? workspaceKey(repository) : "__unbound__";
}

export function loadLandingDraft(repository?: string, storage?: Storage): string {
  return openLandingDraft(repository, undefined, storage);
}

export function openLandingDraft(repository: string | undefined, composer?: ComposerDrafts, storage?: Storage): string {
  const drafts = loadDraftTexts(LANDING_GOAL_STORAGE_KEY, storage);
  const key = landingDraftKey(repository);
  const text = drafts[key];
  if (text?.trim()) return text;
  if (!repository || composer?.attachment(key)) return "";

  // Files can move only once. Bind their text at the same time so switching
  // projects before the first edit cannot split the draft across composers.
  const unbound = landingDraftKey(undefined);
  const inherited = drafts[unbound]?.trim() ? drafts[unbound] : "";
  if (composer?.attachment(unbound)) {
    if (inherited) saveLandingDraft(repository, inherited, storage);
    composer.moveAttachments(unbound, key);
  }
  return inherited;
}

export function saveLandingDraft(repository: string | undefined, text: string, storage?: Storage, previousText = text): void {
  updateDraftTexts(LANDING_GOAL_STORAGE_KEY, drafts => {
    const key = landingDraftKey(repository);
    if (text.trim()) {
      // Only the first edit can claim inherited text. Another window may
      // already have replaced the unbound draft since this composer loaded.
      if (repository && !drafts[key]?.trim() && drafts.__unbound__ === previousText) delete drafts.__unbound__;
      drafts[key] = text;
    } else {
      delete drafts[key];
    }
  }, storage);
}

export function clearLandingDraft(repository?: string, storage?: Storage): void {
  updateDraftTexts(LANDING_GOAL_STORAGE_KEY, drafts => {
    delete drafts[landingDraftKey(repository)];
  }, storage);
}

/** Claim only the text displayed in this window, including an inherited draft.
 * A rejected submission can restore it until another window starts typing. */
export function takeLandingDraft(repository: string | undefined, text: string, storage?: Storage) {
  const key = landingDraftKey(repository);
  let claimed = false;
  updateDraftTexts(LANDING_GOAL_STORAGE_KEY, drafts => {
    const source = drafts[key] ? key : "__unbound__";
    if (!text || drafts[source] !== text) return false;
    delete drafts[source];
    claimed = true;
  }, storage);
  return () => {
    if (!claimed) return;
    claimed = false;
    updateDraftTexts(LANDING_GOAL_STORAGE_KEY, drafts => {
      if (drafts[key] !== undefined) return false;
      drafts[key] = text;
    }, storage);
  };
}

import { loadDraftTexts, updateDraftTexts } from "./draftStorage";
import { workspaceKey } from "./workspaceConversations";

export const LANDING_GOAL_STORAGE_KEY = "pi_n_landing_goal_drafts";

export function landingDraftKey(repository?: string): string {
  return repository ? workspaceKey(repository) : "__unbound__";
}

export function loadLandingDraft(repository?: string, storage?: Storage): string {
  const drafts = loadDraftTexts(LANDING_GOAL_STORAGE_KEY, storage);
  const text = drafts[landingDraftKey(repository)];
  if (typeof text === "string" && text.trim()) return text;
  // Inherit text typed before opening a project unless this workspace has its own draft.
  return repository && drafts.__unbound__?.trim() ? drafts.__unbound__ : "";
}

export function saveLandingDraft(repository: string | undefined, text: string, storage?: Storage): void {
  updateDraftTexts(LANDING_GOAL_STORAGE_KEY, drafts => {
    const key = landingDraftKey(repository);
    if (text.trim()) {
      drafts[key] = text;
      if (repository && drafts.__unbound__ === text) delete drafts.__unbound__;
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

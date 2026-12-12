import type { PlanMode } from "../../../types";
import { ComposerDrafts, revokePreview } from "../../../services/composerDrafts";
import { landingDraftKey, takeLandingDraft } from "../../../services/landingDraft";

/** Claim before dispatch, not at completion. Another home composer can accept
 * a fresh draft while this request is in flight. Only restore into empty slots. */
export function claimPlannerDraft(drafts: ComposerDrafts, repository: string, mode: PlanMode,
  landingGoal: string, preserve = false, extensionId?: string) {
  const key = landingDraftKey(repository);
  const extensionKey = ComposerDrafts.extensionKey(key, mode);
  const ids = drafts.extensionDraftIds;
  if (extensionId && ids.get(extensionKey) === extensionId) ids.delete(extensionKey);
  const restoreText = preserve ? undefined : takeLandingDraft(repository, landingGoal);
  const attachments = preserve ? [] : [...drafts.attachments(key)];
  if (!preserve) {
    drafts.clearAttachments(key, { revoke: false });
    drafts.clearAttachments(landingDraftKey(undefined));
  }
  return {
    restore(extensionExpired: boolean) {
      restoreText?.();
      if (extensionId && !extensionExpired && !ids.has(extensionKey)) ids.set(extensionKey, extensionId);
      if (attachments.length && !drafts.attachments(key).length) {
        drafts.setAttachments(key, attachments.splice(0), { revokeReplaced: false });
      }
    },
    release() {
      for (const item of attachments.splice(0)) revokePreview(item);
    },
  };
}

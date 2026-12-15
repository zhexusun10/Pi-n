import { WORKSPACE_IMAGE_SETTLED_EVENT } from "../../WorkspaceImages";

/** Wait for mounted transcript images in or near the initial viewport. */
export function waitForTranscriptImages(scroller: HTMLElement | null, onReady: () => void,
  installCleanup: (cleanup: () => void) => void) {
  const IMAGE_REVEAL_WAIT_MS = 600;
  const getPendingImages = (): HTMLImageElement[] => {
    if (!scroller) return [];
    const sr = scroller.getBoundingClientRect();
    const pending: HTMLImageElement[] = [];
    for (const img of scroller.querySelectorAll<HTMLImageElement>(".markdown-content img")) {
      if (img.hasAttribute("data-deferred") || img.getClientRects().length === 0) continue;
      const isWorkspacePending =
        img.getAttribute("aria-busy") === "true" ||
        (Boolean(img.dataset.workspacePath) && !img.getAttribute("src"));
      const src = img.getAttribute("src");
      const isSrcPending = Boolean(src) && !img.complete;
      if (!isWorkspacePending && !isSrcPending) continue;
      if (!isWorkspacePending && img.loading === "lazy" && sr.height > 0) {
        const ir = img.getBoundingClientRect();
        if (ir.bottom < sr.top - sr.height || ir.top > sr.bottom + sr.height) continue;
      }
      pending.push(img);
    }
    return pending;
  };
  const pendingImages = getPendingImages();
  if (!pendingImages.length) return false;
  let finished = false;
  const finishWait = () => {
    if (finished) return;
    finished = true;
    onReady();
  };
  const checkReady = () => {
    if (finished) return;
    if (getPendingImages().length === 0) finishWait();
  };
  const listeners: Array<() => void> = [];
  for (const img of pendingImages) {
    const onDone = () => {
      if (img.complete && img.naturalWidth > 0 && typeof img.decode === "function") {
        img.decode().then(checkReady, checkReady);
      } else {
        checkReady();
      }
    };
    img.addEventListener("load", onDone, { once: true });
    img.addEventListener("error", onDone, { once: true });
    img.addEventListener("pi-n:image-error", onDone, { once: true });
    listeners.push(() => {
      img.removeEventListener("load", onDone);
      img.removeEventListener("error", onDone);
      img.removeEventListener("pi-n:image-error", onDone);
    });
  }
  const onWorkspaceSettled = () => checkReady();
  scroller?.addEventListener(WORKSPACE_IMAGE_SETTLED_EVENT, onWorkspaceSettled);
  const timer = setTimeout(finishWait, IMAGE_REVEAL_WAIT_MS);
  const cleanup = () => {
    finished = true;
    clearTimeout(timer);
    scroller?.removeEventListener(WORKSPACE_IMAGE_SETTLED_EVENT, onWorkspaceSettled);
    for (const off of listeners) off();
  };
  installCleanup(cleanup);
  checkReady();
  return true;
}

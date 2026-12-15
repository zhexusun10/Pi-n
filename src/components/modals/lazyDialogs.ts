import { lazyDialog } from "../ui/lazySurface";

// These dialogs can open both independently and inside Settings. Keep each
// import behind its own boundary so a failed child never poisons its parent.
export const LazyConfirmModal = lazyDialog("ConfirmModal",
  async () => ({ default: (await import("./ConfirmModal")).ConfirmModal }),
  ({ config, onClose }) => { config?.onCancel?.(); onClose(); },
);

export const LazyScopedModelsModal = lazyDialog("ScopedModelsModal",
  async () => ({ default: (await import("./ScopedModelsModal")).ScopedModelsModal }),
);

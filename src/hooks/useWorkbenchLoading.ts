import { useEffect, useState } from "react";
import { loadWorkbench, preloadWorkbench } from "../services/workbenchLoader";

type WorkbenchComponent = typeof import("../components/views/AppGraphWorkbench").AppGraphWorkbench;
type WorkbenchLoadKind = "initial" | "navigation";
const WORKBENCH_LOAD_NOTICE_DELAY_MS = 500;

export function useWorkbenchLoading(isLandingView: boolean, navigationPending: boolean) {
  const [Workbench, setWorkbench] = useState<WorkbenchComponent | null>(null);
  const [workbenchLoadFailed, setWorkbenchLoadFailed] = useState(false);
  const [workbenchLoadKind, setWorkbenchLoadKind] = useState<WorkbenchLoadKind>("initial");
  useEffect(() => {
    if (isLandingView || Workbench) return;
    let active = true;
    // A new conversation loads quietly behind its retained composer; the
    // navigation handler marks existing conversations before starting a read.
    setWorkbenchLoadFailed(false);
    void loadWorkbench().then(module => {
      if (active) setWorkbench(() => module.AppGraphWorkbench);
    }).catch(error => {
      if (active) {
        console.error("Could not load conversation view", error);
        setWorkbenchLoadFailed(true);
      }
    });
    return () => { active = false; };
  }, [isLandingView, Workbench]);
  // Keep the existing, opaque composer on screen until the destination is
  // ready; switching to an empty Suspense fallback would break its handoff.
  // This retained landing input is only a disabled placeholder, not a Stop
  // control for the running conversation whose workbench is still loading.
  const waitingForWorkbench = !isLandingView && !Workbench;
  const waitingForConversation = navigationPending || waitingForWorkbench;
  const showLandingView = isLandingView || waitingForWorkbench;
  // A warm cache resolves in a frame; announce the wait only once it is real.
  const [showLoadNotice, setShowLoadNotice] = useState(false);
  useEffect(() => {
    if (!waitingForConversation) {
      setShowLoadNotice(false);
      return;
    }
    const timer = setTimeout(() => setShowLoadNotice(true), WORKBENCH_LOAD_NOTICE_DELAY_MS);
    return () => clearTimeout(timer);
  }, [waitingForConversation]);

  const showWorkbenchLoadStatus = workbenchLoadFailed ||
    (showLoadNotice && workbenchLoadKind === "navigation");

  const beginNavigation = () => {
    setWorkbenchLoadKind("navigation");
    setWorkbenchLoadFailed(false);
    preloadWorkbench();
  };
  return { Workbench, workbenchLoadFailed, beginNavigation, beginNewConversation: () => setWorkbenchLoadKind("initial"), waitingForConversation, showLandingView, showWorkbenchLoadStatus };
}

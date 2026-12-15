import { createContext, useCallback, useEffect, useRef, useState } from "react";

export const TranscriptCatchUp = createContext(false);

// A resumed reader may need several byte pages to reach the old high water.
// Associate the flag with the published page, not a timer after navigation.
export function useTranscriptCatchUp(resuming: boolean) {
  const pending = useRef(resuming || (typeof document !== "undefined" && document.hidden));
  const [catchingUp, setCatchingUp] = useState(false);
  useEffect(() => {
    const pause = () => { if (document.hidden) pending.current = true; };
    document.addEventListener("visibilitychange", pause);
    return () => document.removeEventListener("visibilitychange", pause);
  }, []);
  const recordPage = useCallback((complete: boolean) => {
    setCatchingUp(pending.current);
    if (complete && !document.hidden) pending.current = false;
  }, []);
  return { catchingUp, recordPage };
}

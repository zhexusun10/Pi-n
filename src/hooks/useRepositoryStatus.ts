import { useCallback, useEffect, useRef, useState } from "react";
import { t } from "../i18n";
import { RequestTimeoutError } from "../services/requestTimeout";
import { runtimeService } from "../services/runtime";
import { shareJson } from "../services/structuralSharing";

type Binding = Omit<Awaited<ReturnType<typeof runtimeService.repositoryStatus>>, "branchStatus">;

// The sidebar's local Git poll already validates the selected binding. Publish
// that part independently so a branch change does not re-render the whole App.
// Explicit checks before a write still bypass this display-only projection.
export function useRepositoryStatus(repository: string) {
  const [binding, setBinding] = useState<Binding>();
  const latest = useRef(0);
  useEffect(() => {
    setBinding(undefined);
    return () => { latest.current++; };
  }, [repository]);

  const readLocalStatus = useCallback(async (path: string, signal: AbortSignal, includeBranch = true) => {
    const ticket = ++latest.current;
    const current = () => !signal.aborted && ticket === latest.current;
    const read = async (withBranch: boolean) => {
      const { branchStatus, ...status } = await runtimeService.repositoryStatus(path, signal, withBranch);
      if (status.repository !== path) throw new Error("Unexpected repository status");
      if (current()) setBinding(previous => shareJson(previous, status));
      return branchStatus ?? null;
    };
    const fail = (error: unknown) => {
      if (current()) setBinding(previous => shareJson(previous, {
        repository: path, valid: false, error: t("无法确认项目绑定：{0}", String(error)),
      }));
    };
    try {
      return await read(includeBranch);
    } catch (error) {
      // Slow Git history can exhaust the combined request's timeout. Verify
      // the directory separately and let the sidebar retain its last refs.
      if (current() && includeBranch && error instanceof RequestTimeoutError) await read(false).catch(fail);
      else fail(error);
      throw error;
    }
  }, []);
  return { repositoryStatus: binding?.repository === repository ? binding : undefined, readLocalStatus };
}

export type ReadLocalStatus = ReturnType<typeof useRepositoryStatus>["readLocalStatus"];

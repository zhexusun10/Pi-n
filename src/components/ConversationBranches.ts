import { createContext } from "react";
import type { GraphEvent, PlanMode, ReplyCheckpoint } from "../types";

export type BranchRun = (runId: string, checkpoint?: ReplyCheckpoint, mode?: PlanMode) => void;

// App provides this context before the lazy workbench loads. Keep it independent
// of reply rendering so the landing page doesn't import the Markdown engine.
export const ConversationBranches = createContext<{
  runId: string;
  inherited?: GraphEvent;
  branch?: BranchRun;
  allowCompile?: boolean;
} | null>(null);

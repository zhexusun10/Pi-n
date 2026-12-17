import { createContext } from "react";
import type { GraphEvent, ReplyCheckpoint } from "../types";

// App provides this context before the lazy workbench loads. Keep it independent
// of reply rendering so the landing page doesn't import the Markdown engine.
export const ConversationBranches = createContext<{
  runId: string;
  inherited?: GraphEvent;
  branch: (runId: string, checkpoint: ReplyCheckpoint) => void;
} | null>(null);

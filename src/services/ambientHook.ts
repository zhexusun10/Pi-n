/// <reference types="vite/client" />
import { locale } from "../i18n";
import zh from "./ambientHook.zh.txt?raw";
import en from "./ambientHook.en.txt?raw";

export interface HookDestination {
  definitionPath: string;
  statusPath: string;
  scriptsDirectory: string;
  localData: string;
  dataRoot: string;
  currentRunId?: string;
  sourceLogPath?: string;
  modelCatalogPath?: string;
}

export function ambientHookTemplate(destination: HookDestination, request = "", language = locale) {
  const chinese = language === "zh-CN";
  const { currentRunId, modelCatalogPath, sourceLogPath } = destination;
  const fields: Record<string, string> = {
    DEFINITION: destination.definitionPath,
    STATUS: destination.statusPath,
    SCRIPTS: destination.scriptsDirectory,
    LOCAL: destination.localData,
    SOURCE_LOG: sourceLogPath
      ? `\n${chinese ? "当前对话 JSONL（只读，非固定事件来源）：" : "Current conversation JSONL (read only; not a fixed source): "}${sourceLogPath}`
      : "",
    CURRENT: currentRunId
      ? (chinese ? `仅在指定当前对话时用 "current"（已绑定 ${currentRunId}）。` : `Only when requested, "current" refers to ${currentRunId} at draft time.`)
      : (chinese ? "本草稿未绑定对话；仅需本次编写对话时，从 PI_N_ACTIVE_RUN_ID 取实际 ID。" : "No bound conversation. Only if asked to use the authoring conversation, read its ID from PI_N_ACTIVE_RUN_ID."),
    CATALOG: modelCatalogPath
      ? `\n${chinese ? "仅需选模型或思考等级时查：" : "Only to select a model or thinking level, consult: "}${modelCatalogPath}`
      : "",
  };
  // Use the backend's binding, never a later sidebar selection. One pass keeps
  // native paths and user text literal even when they look like placeholders.
  const body = (chinese ? zh : en).replace(/\r\n/g, "\n").trimEnd()
    .replace(/@@(DEFINITION|STATUS|SCRIPTS|LOCAL|SOURCE_LOG|CURRENT|CATALOG)@@/g, (_, key: string) => fields[key]);
  return `/ambient hook\n${body}${request ? `\n\n${request}` : ""}`;
}

/// <reference types="vite/client" />
import { locale, translate } from "../i18n";
import { HOOK_GUIDE_SEPARATOR, HOOK_MESSAGE_PREFIX } from "./ambientHookMessage";
import zh from "./ambientHook.zh.txt?raw";
import en from "./ambientHook.en.txt?raw";

export interface HookDestination {
  definitionPath: string;
  statusPath: string;
  scriptsDirectory: string;
  localData: string;
  dataRoot: string;
  referenceDirectory: string;
  currentRunId?: string;
  currentMode?: "direct" | "compile";
  sourceLogPath?: string;
  modelCatalogPath?: string;
}

export interface HookArtifacts {
  directory: string;
  files: string[];
  truncated: boolean;
}

export function ambientHookTemplate(destination: HookDestination, request = "", language = locale) {
  const body = ambientHookPrompt(destination, undefined, language);
  return `/ambient hook\n${body}${request ? `\n\n${request}` : ""}`;
}

export function ambientHookPrompt(destination: HookDestination, form?: { trigger: string; work: string; target: string }, language = locale) {
  const chinese = language === "zh-CN";
  const [guide, questions = ""] = (chinese ? zh : en).replace(/\r\n/g, "\n").split("@@QUESTIONS@@");
  const { modelCatalogPath, sourceLogPath } = destination;
  const fields: Record<string, string> = {
    POSITION: chinese ? (form ? "以上" : "文末") : (form ? "above" : "below"),
    DEFINITION: destination.definitionPath,
    STATUS: destination.statusPath,
    REFERENCE: destination.referenceDirectory,
    SCRIPTS: destination.scriptsDirectory,
    LOCAL: destination.localData,
    SOURCE_LOG: sourceLogPath
      ? `\n${chinese ? "当前对话 JSONL（只读，非固定事件来源）：" : "Current conversation JSONL (read only; not a fixed source): "}${sourceLogPath}`
      : "",
    CURRENT: binding(destination, chinese),
    CATALOG: modelCatalogPath
      ? `\n${chinese ? "仅需选模型或思考等级时查：" : "Only to select a model or thinking level, consult: "}${modelCatalogPath}`
      : "",
  };
  // Use the backend's binding, never a later sidebar selection. One pass keeps
  // native paths and user text literal even when they look like placeholders.
  const body = (form ? guide : guide + questions).trimEnd()
    .replace(/@@(DEFINITION|STATUS|REFERENCE|SCRIPTS|LOCAL|SOURCE_LOG|CURRENT|CATALOG|POSITION)@@/g, (_, key: string) => fields[key]);
  if (!form) return body;
  const colon = chinese ? "：" : ": ";
  const summary = [
    HOOK_MESSAGE_PREFIX + form.trigger,
    translate(language, "执行内容") + colon + form.work,
    translate(language, "目标对话") + colon + form.target,
  ].join("\n");
  return summary + HOOK_GUIDE_SEPARATOR + body;
}

function binding({ currentRunId, currentMode }: HookDestination, chinese: boolean) {
  if (!currentRunId) return chinese
    ? '本草稿没有绑定，不能用 "current"。续接本次编写对话时，从 PI_N_ACTIVE_RUN_ID 取实际 ID。'
    : 'No binding: do not use "current". To continue the writer, use the actual ID from PI_N_ACTIVE_RUN_ID.';
  if (currentMode === 'compile') return chinese
    ? `"target":"current" 指打开草稿的 Compile（${currentRunId}），不是本次编写的 Direct。续接编写者需从 PI_N_ACTIVE_RUN_ID 取实际 ID。`
    : `"target":"current" means the selected Compile (${currentRunId}), not the writing Direct. To continue the writer, use the actual ID from PI_N_ACTIVE_RUN_ID.`;
  if (currentMode === 'direct') return chinese
    ? `若要求续接本次编写的 Direct（${currentRunId}），写 "target":"current"，验收时 defaultTarget 应为 current。`
    : `To continue this writing Direct (${currentRunId}), set "target":"current" and verify that defaultTarget is current.`;
  return chinese
    ? `续接打开草稿的对话（${currentRunId}）写 "target":"current"。`
    : `To continue the conversation selected at draft time (${currentRunId}), write "target":"current".`;
}

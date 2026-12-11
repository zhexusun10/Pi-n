import { locale } from "../i18n";

const definitionLayout = "<pi-n local data>/ambient-hooks/<project-key>/<hook-id>/hook.json";

export function ambientHookTemplate(language = locale) {
  const fields = language === "zh-CN" ? [
    "请在这个 Direct 对话里编写并启用一个 Hook。默认归属当前项目；如果我点名其他项目，就为那个项目创建。",
    `交付文件：${definitionLayout}。由 Receiver 校验并保存 hook.json，辅助脚本放在同目录的 scripts/ 下。`,
    "运行方式：本机事件源 POST 包含 id、type、payload 的 JSON。事件匹配后，Receiver 展开提示词，唤醒目标会话。",
    "",
    "名称：构建失败分析",
    "唤醒条件：build.finished",
    '匹配字段：{"status":"failed"}',
    "事件来源：外部调用（也可由 pi-n 托管监听脚本）",
    "动态提示词：分析 {{payload.branch}} 上失败的构建。",
    "会话：每次新开（也可续接目标项目中的已有会话）",
    "执行模式：Direct（也可选择 Compile）",
    "自动化操作：总结失败原因和修复建议。",
    "脚本需求（选填）：可以让被唤醒的 Agent 调用 {{hook.dir}}/scripts/ 下的处理脚本。",
  ] : [
    "Author and enable a hook in this Direct conversation. Use the current project by default. If I name another project, create the hook for that project.",
    `Deliverable: ${definitionLayout}. The receiver validates and saves hook.json. Place supporting scripts in the sibling scripts/ directory.`,
    "Runtime: A local event source POSTs JSON containing id, type and payload. On a match the receiver expands the prompt and wakes the target conversation.",
    "",
    "Name: Build failure analysis",
    "Wake event: build.finished",
    'Match fields: {"status":"failed"}',
    "Event source: External caller (or a listener managed by pi-n).",
    "Dynamic prompt: Analyze the failed build on {{payload.branch}}.",
    "Session: Create a new conversation each time (or continue an existing conversation in the target project).",
    "Execution mode: Direct (or choose Compile).",
    "Actions: Summarize the cause and suggest a fix.",
    "Scripts (optional): The awakened agent can run a helper under {{hook.dir}}/scripts/.",
  ];
  return ["/ambient hook", ...fields].join("\n");
}

export interface HookAuthoringContext {
  prepareUrl: string;
  portFile: string;
  contextId: string;
  projects: string[];
}

export function hookAuthoringPrompt(request: string, context: HookAuthoringContext, sourceRunId?: string) {
  const example = {
    name: "Build failure analysis", wakeEvent: "build.finished", matchFields: { status: "failed" },
    dynamicPrompt: "Analyze the failed build on {{payload.branch}}.", actions: "Summarize the failure.",
    mode: "direct", targetRunId: null, source: { type: "external" },
  };
  return [
    request, "",
    "Pi-n authoring contract",
    `Choose the owner from the user's request before creating any files. Known project names: ${JSON.stringify(context.projects)}. POST application/json to ${context.prepareUrl}. For the current project send ${JSON.stringify({ contextId: context.contextId })}. For a different named project add the field "project" with its name. If the user explicitly supplied an absolute directory, send {"repository":"<user-supplied directory>"} instead. Clarify ambiguous or unresolved targets; never fall back to the current project for an explicit other-project request.`,
    "Use response.result for this Hook's directory, definitionPath, definition URL (url), editor Bearer token (editor), and portFile. Use those values for all writes. The authoring conversation stays in its originating project.",
    'Implement requested scripts using an installed interpreter. To save a helper, replace the final /definition in url with /file, then POST {"path":"scripts/analyze.py","content":"<complete source text>"} using application/json and the editor Bearer token. Check each response.',
    "Author hook.json using this example as the schema. Adapt its values to the user's request.",
    JSON.stringify(example, null, 2),
    "wakeEvent matches the event type exactly. matchFields maps top-level payload keys to exact JSON values; {} matches every payload for that type. dynamicPrompt and actions both expand {{payload.nested.field}} and {{hook.dir}} once. Either can instruct the agent to run a helper. Create each referenced script. Pass event values as data.",
    'For an external caller use {"type":"external"}. For a managed foreground listener use e.g. {"type":"managed","program":"python3","script":"scripts/watch.py","args":[]}. Pi-n starts it from the Hook directory on save and at startup, restarts it on exit, and stops it at shutdown. It supplies PI_N_HOOK_URL, PI_N_HOOK_TOKEN, PI_N_HOOK_DIR and PI_N_PROJECT.',
    'Select mode "direct" or "compile". targetRunId:null starts a fresh conversation per match. To continue an existing conversation, use a run ID belonging to the selected project with the same mode. A running Direct task or Planner receives a steer; an idle Compile conversation receives a planning revision.',
    sourceRunId ? `The originating conversation ID is ${JSON.stringify(sourceRunId)}. Use it as a target only if the user asks to continue it and the selected owner is the current project.` : "If asked to continue this new Direct authoring conversation in the current project, obtain its durable ID from PI_N_ACTIVE_RUN_ID.",
    "POST the manifest JSON to url with the editor Bearer token. The receiver validates it and saves hook.json atomically. Reuse this endpoint for revisions. On success report the saved path, event URL, event token and a matching local JSON POST example. Keep the editor token private.",
    'Each delivery reads hook.json and sends Pi a prompt with schemaVersion, hook, event, task and actions. Example event: {"id":"build-42","type":"build.finished","payload":{"status":"failed","branch":"main"}}. Retries reuse the same event id and body.',
    `After a restart read the current port from ${JSON.stringify(context.portFile)} and keep the host fixed at 127.0.0.1. Respond in the user's language.`,
  ].join("\n");
}

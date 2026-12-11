import { locale } from "../i18n";

const definitionLayout = "<pi-n local data>/ambient-hooks/<project-key>/<hook-id>/hook.json";

export function ambientHookTemplate(language = locale) {
  const fields = language === "zh-CN" ? [
    "请为当前项目创建并启用一个 Hook。如果我点名其他项目，就为那个项目创建。",
    "",
    "我的需求：当本机 CI 发来构建失败事件时，新开一个会话，分析这次构建为什么失败。",
    "",
    "新会话的执行模式可以留空，默认用 Direct（单 Agent），也可以指定 Compile（多 Agent）。要续接已有会话，写明目标会话即可，执行模式沿用该会话。",
    "如果需要监听事件、运行脚本或执行其他自动化操作，可以直接写进需求里。",
  ] : [
    "Create and enable a hook for the current project. If I name another project, create it for that project.",
    "",
    "My request: When local CI reports a failed build, start a new conversation and explain why the build failed.",
    "",
    "For a new conversation, leave the mode blank to use Direct (single agent), or specify Compile (multi-agent). To continue an existing conversation, name it and its mode carries over.",
    "If you need a listener, a script, or another automated action, describe it in the request.",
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
    dynamicPrompt: "Analyze the failed build on {{payload.branch}}.",
    targetRunId: null, source: { type: "external" },
  };
  return [
    request, "",
    "Pi-n authoring contract",
    `Choose the owner from the user's request before creating any files. Known project names: ${JSON.stringify(context.projects)}. POST application/json to ${context.prepareUrl}. For the current project send ${JSON.stringify({ contextId: context.contextId })}. For a different named project add the field "project" with its name. If the user explicitly supplied an absolute directory, send {"repository":"<user-supplied directory>"} instead. Clarify ambiguous or unresolved targets; never fall back to the current project for an explicit other-project request.`,
    `The receiver validates and saves ${definitionLayout}. Use response.result for this Hook's directory, definitionPath, definition URL (url), editor Bearer token (editor), and portFile. Use those values for all writes.`,
    'Implement requested scripts using an installed interpreter. To save a helper, replace the final /definition in url with /file, then POST {"path":"scripts/analyze.py","content":"<complete source text>"} using application/json and the editor Bearer token. Check each response.',
    "Translate the user's natural-language request into hook.json using this example. Derive the event, match fields and dynamic prompt from the request. Add actions only when the user requests automation.",
    JSON.stringify(example, null, 2),
    "wakeEvent matches the event type exactly. matchFields maps top-level payload keys to exact JSON values; {} matches every payload for that type. dynamicPrompt and actions both expand {{payload.nested.field}} and {{hook.dir}} once. Either can instruct the agent to run a helper. Create each referenced script. Pass event values as data.",
    'For an external caller use {"type":"external"}. For a managed foreground listener use e.g. {"type":"managed","program":"python3","script":"scripts/watch.py","args":[]}. Pi-n starts it from the Hook directory on save and at startup, restarts it on exit, and stops it at shutdown. It supplies PI_N_HOOK_URL, PI_N_HOOK_TOKEN, PI_N_HOOK_DIR and PI_N_PROJECT.',
    'With targetRunId:null, each match starts a new conversation. Omit mode for the default "direct" (single agent), or set "compile" for multi-agent execution. For an existing conversation, set targetRunId to its ID in the selected project and omit mode. The receiver uses the target’s current mode. A running task or Planner receives a steer and an idle Compile conversation receives a planning revision.',
    sourceRunId ? `The originating conversation ID is ${JSON.stringify(sourceRunId)}. Use it as a target only if the user asks to continue it and the selected owner is the current project.` : "If asked to continue this conversation in the current project, obtain its ID from PI_N_ACTIVE_RUN_ID.",
    "POST the manifest JSON to url with the editor Bearer token. The receiver validates it and saves hook.json atomically. Reuse this endpoint for revisions. On success report the saved path, event URL, event token and a matching local JSON POST example. Keep the editor token private.",
    'Each delivery reads hook.json and sends Pi a prompt with schemaVersion, hook, event, task and actions. Example event: {"id":"build-42","type":"build.finished","payload":{"status":"failed","branch":"main"}}. Retries reuse the same event id and body.',
    `After a restart read the current port from ${JSON.stringify(context.portFile)} and keep the host fixed at 127.0.0.1. Respond in the user's language.`,
  ].join("\n");
}

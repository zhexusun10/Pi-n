import { locale } from "../i18n";
import type { ProviderCatalog } from "./providerAuth";

export interface HookDestination {
  definitionPath: string;
  scriptsDirectory: string;
  dataRoot: string;
}

export function ambientHookTemplate(destination: HookDestination, models: ProviderCatalog["models"], sourceRunId?: string, request = "", language = locale) {
  const currentId = sourceRunId ? JSON.stringify(sourceRunId) : "PI_N_ACTIVE_RUN_ID";
  const modelList = models.map(model =>
    JSON.stringify({ model: `${model.provider}/${model.id}`, thinkingLevels: model.thinkingLevels }));

  const lines = language === "zh-CN" ? [
    "请依据文末需求编写一个项目 Hook。每个 Hook 唤醒的都是 coding agent（编程 Agent），可以阅读项目代码、使用工具并运行脚本。本机运行时监控下面的文件，校验成功后自动启用。先准备需求中用到的脚本，最后把完整定义写入这个文件。",
    `hook.json 的绝对路径：${destination.definitionPath}`,
    `新建 Hook 专用脚本默认保存到：${destination.scriptsDirectory}`,
    `本地数据根目录：${destination.dataRoot}`,
    "projectPath 是 hook.json 里的可选路径。省略、null 或留空时，Hook 属于当前对话的项目。如果我的需求指定了另一个项目，把它的目录写入 projectPath。相对路径以当前项目目录为基准。事件在所属项目中执行，唤醒的对话显示在该项目侧栏的 Hook 分组。Hook 文件始终保存在上面的路径。已有脚本可以留在原处，通过绝对路径引用。",
    "",
    "可用模型及各自支持的 thinking level",
    ...(modelList.length ? modelList : ["当前模型目录没有可用模型。"]),
    "",
    "hook.json 格式",
    "必填字段为 name（Hook 名称）、wakeEvent（精确匹配的事件类型）、matchFields（与事件 payload 顶层键值逐项匹配的对象，空对象匹配此类型的所有事件）、dynamicPrompt（唤醒后交给 Agent 的完整任务）。如果要让 coding agent 自行决定是否运行脚本，把使用条件、脚本路径、解释器和参数直接写进 dynamicPrompt。",
    "model 和 thinkingLevel 分别指定 Direct 或 Compile 执行节点使用的模型 ID 和思考等级。Compile 的规划器通过 plannerModel 和 plannerThinkingLevel 单独指定。每项均可省略或留空：新对话继承应用设置，续接对话继承对话当前设置。填写时使用上面模型目录中对应的值。修改只作用于目标对话后续的执行；已在运行的进程继续使用启动时的设置。",
    "targetRunId 省略或为 null 时，每次匹配新开对话。mode 留空默认 direct（单 Agent），compile 表示多 Agent。续接时，把从归属项目侧栏复制的对话 ID 原样填入 targetRunId，省略 mode。已有对话沿用其模式。仅当我要求续接当前项目的本次对话时，" +
      (sourceRunId ? `使用对话 ID ${currentId}。` : `从环境变量 ${currentId} 读取对话 ID。`),
    "",
    "事件和脚本",
    "若需求要求事件一匹配就运行脚本，在 hook.json 的可选字段 triggerScript 中只填脚本路径。绝对路径直接使用，相对路径从 hook.json 所在目录解析。省略、null 或留空时跳过即时调用。同一个已接收的事件 ID 重试时复用投递记录。",
    "运行时先在 Hook 所属项目目录中执行 triggerScript。脚本从标准输入读取完整事件 JSON（id、type、payload），可通过 PI_N_PROJECT 和 PI_N_HOOK_DIR 获取项目目录与 Hook 目录。把要交给 coding agent 的返回内容写到标准输出。",
    "运行时把实际调用记录和结果自动追加到展开后的动态提示词 task 末尾。记录包括脚本路径、程序、参数、工作目录、exitCode、stdout、stderr 和 error。启动失败、超时或非零退出仍会唤醒 coding agent。单次执行限时 120 秒，每个输出流保留前 32 KiB，stdoutTruncated 和 stderrTruncated 标明截断。dynamicPrompt 可以说明 coding agent 应如何使用结果。",
    "可直接运行本机可执行文件。Unix 可执行脚本使用自己的 shebang。对于需要解释器的脚本，.js/.cjs/.mjs 使用 node，.py 使用 python3（Windows 使用 python），.sh 使用 sh，.bash 使用 bash，.ps1 使用 pwsh（Windows 使用 powershell）。相应解释器需在运行时可用。",
    "source 省略或 type 为 external 时，外部程序投递事件。type 为 managed 时，运行时启动和管理监听器。source.program 是解释器，source.script 是脚本文件的绝对路径或相对 hook.json 所在目录的路径，source.args 是可选的字符串数组。监听器的工作目录是 Hook 目录，PI_N_PROJECT 是项目目录，PI_N_HOOK_DIR 是 Hook 目录。监听器从 PI_N_HOOK_URL 和 PI_N_HOOK_TOKEN 读取投递地址和事件令牌。",
    "若需求涉及编写事件源：发送带事件令牌的 Bearer 认证 HTTP POST，Content-Type 为 application/json，请求体包含唯一字符串 id、事件类型字符串 type 和对象 payload。重试复用同一 id 和内容。运行时会在 hook.json 旁生成 connection.json，外部事件源从中读取 url 和 token。",
    "事件匹配后，运行时将 dynamicPrompt 中双花括号内以 payload. 开头的点分字段路径展开为事件值，将 {{hook.dir}} 展开为 Hook 目录。被唤醒的 Agent 收到 schemaVersion、hook、event 和 task，其中 task 包含展开后的 dynamicPrompt 和本次即时脚本的调用结果（如有）。已有对话正在执行时，事件按输入框的 steer 语义投递。空闲的 Compile 对话在原对话中修订计划。",
    "写完后可读取 connection.json 的 status。active 表示生效，invalid 的 error 字段说明需要改正的内容。",
    "",
    "唤醒条件（什么事件、满足什么条件时触发）：",
    "动态提示词（用自己的话描述 coding agent 被唤醒后要做什么。涉及脚本时，可说明要先执行并交付结果，还是由 agent 按需调用）：",
    "目标对话（新开，或在侧栏右键目标对话，选择「复制对话ID」后粘贴到这里）：",
    "新会话执行模式（选填，默认 Direct 单 Agent，可选 Compile 多 Agent，续接时沿用原模式）：",
    "执行模型 model（选填，Direct 或 Compile 执行节点）：",
    "执行思考等级 thinkingLevel（选填）：",
    "规划模型 plannerModel（选填，仅 Compile）：",
    "规划思考等级 plannerThinkingLevel（选填，仅 Compile）：",
  ] : [
    "Write a project hook for my request below. Every agent awakened by a hook is a coding agent that can read project code, use tools and run scripts. The local runtime watches the following file, validates it and enables the hook. Prepare any scripts my request needs, then write the complete definition to this file.",
    `Absolute path to hook.json: ${destination.definitionPath}`,
    `Default directory for new hook scripts: ${destination.scriptsDirectory}`,
    `Local data root: ${destination.dataRoot}`,
    "Optional projectPath in hook.json selects the owning project directory. Omitted, null or blank uses this conversation’s project. If my request specifies another directory, set projectPath to it. Relative paths resolve against the current project. Events execute there and the awakened conversations appear under Hook in that project’s sidebar. The definition stays at the path above. Existing scripts can be referenced by absolute path.",
    "",
    "Available models and their supported thinking levels",
    ...(modelList.length ? modelList : ["The current catalog has no available models."]),
    "",
    "hook.json format",
    "Required fields are name (hook name), wakeEvent (exact event type), matchFields (object of exact top-level payload key/value matches, empty to accept every event of this type), and dynamicPrompt (the full task for the awakened agent). If the coding agent should decide whether to run a script, put its use conditions, path, interpreter and arguments in dynamicPrompt.",
    "model and thinkingLevel select the model ID and thinking level for Direct or Compile execution nodes. Configure the Compile planner separately with plannerModel and plannerThinkingLevel. Each field is optional. A blank field inherits the application setting for a new conversation or the current setting for an existing one. Use values from the corresponding catalog entry above. Changes apply to subsequent executions in the target conversation. Running processes keep their original settings.",
    "An omitted or null targetRunId starts a new conversation per match. An empty mode defaults to direct (single agent), or select compile (multi-agent). To continue a conversation, set targetRunId to the conversation ID copied from the selected project's sidebar and omit mode. The conversation keeps its mode. Only if I ask to continue this conversation in the current project, " +
      (sourceRunId ? `use the conversation ID ${currentId}.` : `read its ID from the environment variable ${currentId}.`),
    "",
    "Events and scripts",
    "To run a script as soon as an event matches, set the optional triggerScript field in hook.json to the script path alone. Absolute paths are used as given. Relative paths resolve from the directory containing hook.json. Omitted, null or blank skips the immediate call. Retrying an accepted event ID reuses its delivery receipt.",
    "The runtime executes triggerScript in the owning project directory first. The script receives the complete event JSON (id, type and payload) on stdin. PI_N_PROJECT and PI_N_HOOK_DIR identify the project and hook directories. Write the return value for the coding agent to stdout.",
    "The runtime automatically appends the actual invocation and result to the end of the expanded task. The record contains the script path, program, arguments, working directory, exitCode, stdout, stderr and error. A launch failure, timeout or nonzero exit still wakes the coding agent. Each invocation has 120 seconds. The first 32 KiB of each stream are retained, with stdoutTruncated and stderrTruncated indicating truncation. Use dynamicPrompt to tell the coding agent how to use the result.",
    "Native executables can run directly. Executable Unix scripts use their shebang. For scripts that need an interpreter, .js/.cjs/.mjs use node, .py uses python3 (python on Windows), .sh uses sh, .bash uses bash, and .ps1 uses pwsh (powershell on Windows). The interpreter must be available to the runtime.",
    "With source omitted or type external, an external program delivers events. For type managed, the runtime supervises a listener. source.program is its interpreter, source.script is an absolute file path or a path relative to hook.json, and optional source.args is a string array. The listener runs in the hook directory. PI_N_PROJECT and PI_N_HOOK_DIR give the project and hook directories. PI_N_HOOK_URL and PI_N_HOOK_TOKEN give its event URL and token.",
    "When implementing an event source, POST JSON with Content-Type application/json and the event Bearer token. Include a unique string id, a string type and a payload object. Reuse the same id and content for retries. The runtime writes connection.json next to hook.json. External event sources can read url and token from that file.",
    "For matching events the runtime expands double braces enclosing a dotted path beginning with payload. to the event value, and {{hook.dir}} to the hook directory, in dynamicPrompt. The awakened agent receives schemaVersion, hook, event and task. The task contains the expanded dynamicPrompt and the immediate script result if one ran or was attempted. Active conversations receive a steer through the normal composer route. Idle Compile conversations revise their plan in place.",
    "After writing the definition, you can read status in connection.json. Active hooks report active. For invalid definitions, error gives the reason.",
    "",
    "Wake condition (which event and what must be true for it to trigger):",
    "Dynamic prompt (describe what the coding agent should do in your own words. For scripts, say whether to run one first and deliver its result or let the agent call it when needed):",
    "Target conversation (start a new one, or right-click a conversation in the sidebar, choose “Copy conversation ID” and paste it here):",
    "New conversation mode (optional, defaults to single-agent Direct or choose multi-agent Compile. Existing conversations keep their mode):",
    "Execution model (model, optional, Direct or Compile execution nodes):",
    "Execution thinking level (thinkingLevel, optional):",
    "Planner model (plannerModel, optional, Compile only):",
    "Planner thinking level (plannerThinkingLevel, optional, Compile only):",
  ];
  if (request) lines.push("", request);
  return ["/ambient hook", ...lines].join("\n");
}

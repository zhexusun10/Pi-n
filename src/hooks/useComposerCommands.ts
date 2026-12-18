import { useCallback, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { t } from "../i18n";
import { availableCatalogModels, roleModelConfig, normalizeModelThinkingLevels, updateRoleModelConfig } from "../modelConfig";
import type { ThinkingLevel } from "../types";
import { providerAuth } from "../services/providerAuth";
import { piExtensions } from "../services/piExtensions";
import { runtimeService } from "../services/runtime";
import type { HookDestination } from "../services/ambientHook";
import { copyTextToClipboard } from "../services/externalLink";
import { createUuid } from "../lib/uuid";
import { blockedCommands, ComposerModels, mergeCommands, parseSlashCommand, slashQuery, type ExtensionUIRequest, type PiCommandCatalog } from "../services/composerCommands";
import { rememberModelThinkingLevel, resolveRememberedThinkingLevel } from "../services/modelThinkingMemory";

function scoreMatch(candidate: string, query: string): number {
  if (!query) return 1;
  const lower = candidate.toLowerCase();
  if (lower === query) return 100;
  if (lower.startsWith(query)) return 80;
  if (lower.split(/[-_:.\s/]/).some(part => part.startsWith(query))) return 60;
  if (lower.includes(query)) return 40;
  return 0;
}

type CommandSession = { instance: string; commandId: string; runId: string; node?: string; standalone?: boolean; repository?: string; requests: ExtensionUIRequest[] };
type StandaloneCommandState = { status: 'pending' | 'complete' | 'cancelled' | 'failed'; events: ExtensionUIRequest[]; error?: string };
type CommandCatalog = { catalog: PiCommandCatalog; standalone: boolean; draftId?: string };
class ExpiredHomeSession extends Error {}
type CommandCatalogState = { key: string; revision: number; result?: CommandCatalog; loading: boolean; error: string };
const isCommandCatalog = (value: PiCommandCatalog | null | undefined): value is PiCommandCatalog =>
  typeof value?.instance === 'string' && Array.isArray(value.commands) && value.commands.every(command =>
    typeof command?.name === 'string' && (command.description === undefined || typeof command.description === 'string'));
const isDialog = (request: ExtensionUIRequest) => ["select", "confirm", "input", "editor"].includes(request.method ?? "");
const AUTO_DISMISS_NOTICE_MS = 4000;
const WEB_SEARCH_COMMAND = "pi-better-web-search";

async function cancelDialogs(session: CommandSession, requests: ExtensionUIRequest[]) {
  if (session.standalone) {
    await runtimeService.extensionCommand({ repository: session.repository, instance: session.instance, commandId: session.commandId, operation: 'cancel' }).catch(() => {});
    return;
  }
  await Promise.all(requests.filter(isDialog).map(request => runtimeService.composerCommand({
    runId: session.runId, node: session.node, instance: session.instance, commandId: session.commandId, operation: "respond",
    response: { type: "extension_ui_response", id: request.id, cancelled: true },
  }).catch(() => {})));
}

export function useComposerCommands({ text, repository, runId, node, nodeSessionId, planMode, conversationModel, extensionDraftIds, draftKey, setText }: {
  text: string; repository?: string; runId?: string; node?: string; nodeSessionId?: string; planMode?: string; conversationModel?: boolean;
  extensionDraftIds: Map<string, string>; draftKey: string;
  setText: (text: string) => void;
}) {
  const context = useContext(ComposerModels);
  const commandMode = planMode ?? context?.snapshot.planType;
  const role = node || commandMode === "serial" ? "nodeAgent" : "planner";
  const modelNode = conversationModel ? undefined : node;
  const commandRepository = repository || context?.config.repository;
  const scopeKey = JSON.stringify([commandRepository, runId, node, nodeSessionId, role, conversationModel]);
  const identity = useRef(scopeKey);
  identity.current = scopeKey;
  const authorHook = context?.supportsAmbientHooks && !modelNode ? context.authorHook : undefined;
  const canAuthorHook = !!authorHook;
  const hookRetry = useRef<{ text: string; draft: HookDestination } | null>(null);
  const catalog = useSyncExternalStore(providerAuth.subscribeCatalog, providerAuth.getCachedCatalog, () => null);
  const selectionRevision = useSyncExternalStore(piExtensions.subscribeSelection, piExtensions.getSelectionRevision, () => 0);
  const effectiveConfig = context && modelNode && context.snapshot.nodes[modelNode]?.modelOverride && context.snapshot.nodes[modelNode]?.modelConfig
    ? updateRoleModelConfig(context.config, role, context.snapshot.nodes[modelNode].modelConfig!) : context?.config;
  const settings = effectiveConfig ? roleModelConfig(effectiveConfig, role, context?.envOverrides)
    : { model: "", thinkingLevel: "low" as ThinkingLevel };
  const home = !runId && !node && Boolean(commandRepository);
  const plannerWriteTools = context?.config.plannerWriteTools !== false;
  const catalogKey = JSON.stringify([scopeKey, selectionRevision, settings.model, settings.thinkingLevel, plannerWriteTools]);
  const catalogIdentity = useRef(catalogKey);
  catalogIdentity.current = catalogKey;
  const [commandCatalog, setCommandCatalog] = useState<CommandCatalogState>({ key: catalogKey, revision: -1, loading: false, error: '' });
  const [refreshRevision, setRefreshRevision] = useState(0);
  const [speedRevision, setSpeedRevision] = useState(0);
  const catalogRequest = useRef<{ key: string; task: Promise<CommandCatalog> } | null>(null);
  // Browsing '/' is not a commitment to use a process for the next send.
  // Only an actual extension invocation promotes this handle into the draft.
  const menuDraft = useRef<string | undefined>(undefined);
  const commandResult = commandCatalog.key === catalogKey ? commandCatalog.result : undefined;
  const commandResultFresh = !commandCatalog.loading && commandCatalog.key === catalogKey && commandCatalog.revision === refreshRevision && Boolean(commandCatalog.result);
  const commands = commandResult?.catalog;
  const [ui, setUI] = useState<ExtensionUIRequest[]>([]);
  const [noticeState, setNoticeState] = useState<{ text: string; autoDismissMs?: number; id: number }>({ text: "", id: 0 });
  const notice = noticeState.text;
  const showNotice = useCallback((text: string, autoDismissMs?: number) => {
    setNoticeState(previous => ({ text, autoDismissMs, id: previous.id + 1 }));
  }, []);
  const clearNotice = useCallback(() => {
    setNoticeState(previous => (previous.text ? { text: "", id: previous.id + 1 } : previous));
  }, []);
  const [scopedModelsOpen, setScopedModelsOpen] = useState(false);
  const active = useRef<CommandSession | null>(null);
  const generation = useRef(0);
  const settingsKey = JSON.stringify([settings.model, settings.thinkingLevel,
    context?.envOverrides[role], context?.envOverrides[`${role}Thinking`]]);
  const settingsIdentity = useRef(settingsKey);
  settingsIdentity.current = settingsKey;
  const argument = text.match(/^\/(model|thinking)[ \t]+([^\n]*)$/);
  const loginQuery = text.match(/^\/pi-better-web-search[^\S\n]+([^\n]*)$/)?.[1].trim();
  const hasWebSearch = commands?.commands.some(command => command.name === WEB_SEARCH_COMMAND && command.source === "extension");
  const completeAmbientHook = /^\/ambient[ \t]+(?:h|ho|hoo|hook)?$/.test(text);
  const completeWebSearchLogin = Boolean(hasWebSearch && loginQuery !== undefined
    && loginQuery !== "login" && "login".startsWith(loginQuery.toLowerCase()));
  const model = catalog?.models.find(item => `${item.provider}/${item.id}` === settings.model);
  const levels = model?.thinkingLevels ?? [];

  useEffect(() => {
    if (!noticeState.text || !noticeState.autoDismissMs) return;
    const timer = setTimeout(() => {
      setNoticeState(previous => (previous.id === noticeState.id ? { text: "", id: previous.id + 1 } : previous));
    }, noticeState.autoDismissMs);
    return () => clearTimeout(timer);
  }, [noticeState]);

  // A menu-only worker has the old tool and command selection baked in.
  // Committed drafts have already moved to extensionDraftIds and keep their session.
  useEffect(() => () => {
    const instance = menuDraft.current;
    menuDraft.current = undefined;
    if (instance) void runtimeService.extensionCommand({ operation: 'release', repository: commandRepository, instance }).catch(() => {});
  }, [scopeKey, commandRepository, selectionRevision]);

  useEffect(() => {
    setUI([]); clearNotice(); setScopedModelsOpen(false);
    return () => {
      generation.current++;
      hookRetry.current = null;
      catalogRequest.current = null;
      const session = active.current;
      active.current = null;
      if (session) void cancelDialogs(session, session.requests.splice(0));
    };
  }, [scopeKey, clearNotice]);
  const loadCommandCatalog = useCallback((refresh = false): Promise<CommandCatalog> => {
    const key = JSON.stringify([catalogKey, refreshRevision]);
    if (catalogRequest.current?.key === key) return catalogRequest.current.task;
    setCommandCatalog(previous => ({ key: catalogKey,
      revision: previous.key === catalogKey ? previous.revision : -1,
      result: previous.key === catalogKey ? previous.result : undefined, loading: true, error: '' }));
    const startedGeneration = generation.current;
    const task = (async () => {
      if (runId && !runId.startsWith('pending-')) {
        const catalog = await runtimeService.composerCommand<PiCommandCatalog>({ runId, node, operation: 'catalog' }).catch(() => null);
        if (isCommandCatalog(catalog)) return { catalog, standalone: false };
      }
      const activeDraftId = home ? extensionDraftIds.get(draftKey) : undefined;
      const current = () => generation.current === startedGeneration && catalogIdentity.current === catalogKey
        && catalogRequest.current?.task === task && extensionDraftIds.get(draftKey) === activeDraftId;
      const read = (draftId?: string) => runtimeService.extensionCommand<PiCommandCatalog & { draftExpired?: boolean; draftId?: string }>({
        repository: commandRepository, model: settings.model, operation: 'catalog', nodeScope: !!modelNode, mode: commandMode,
        ...(home ? { home, draftId, plannerWriteTools, thinkingLevel: settings.thinkingLevel, refresh } : {}),
      });
      let draftId = home ? activeDraftId ?? menuDraft.current : undefined;
      let catalog = await read(draftId);
      if (catalog?.draftExpired && draftId && current()) {
        if (activeDraftId) {
          extensionDraftIds.delete(draftKey);
          throw new ExpiredHomeSession(t('扩展会话已失效，请重新执行扩展指令。'));
        }
        // An unused menu has no command state to lose on eviction.
        menuDraft.current = undefined;
        draftId = undefined;
        catalog = await read();
      }
      if (!isCommandCatalog(catalog)) throw new Error('Invalid extension command catalog');
      if (home && catalog.draftId) {
        if (!current()) {
          if (!draftId) void runtimeService.extensionCommand({ operation: 'release', repository: commandRepository, instance: catalog.instance }).catch(() => {});
          throw new Error('Home composer changed');
        }
        if (!activeDraftId) menuDraft.current = catalog.draftId;
      }
      return { catalog, standalone: true, draftId: catalog.draftId };
    })().then(result => {
      if (catalogIdentity.current === catalogKey && catalogRequest.current?.task === task) {
        setCommandCatalog({ key: catalogKey, revision: refreshRevision, result, loading: false, error: '' });
      }
      return result;
    }, error => {
      if (catalogIdentity.current === catalogKey && catalogRequest.current?.task === task) {
        setCommandCatalog({ key: catalogKey, revision: -1, loading: false,
          error: error instanceof ExpiredHomeSession ? error.message : t('扩展指令加载失败，请重试。') });
      }
      throw error;
    }).finally(() => { if (catalogRequest.current?.task === task) catalogRequest.current = null; });
    catalogRequest.current = { key, task };
    return task;
  }, [catalogKey, refreshRevision, runId, node, modelNode, commandRepository, settings.model, settings.thinkingLevel,
    draftKey, extensionDraftIds, home, commandMode, plannerWriteTools]);
  const commandTrigger = slashQuery(text) !== undefined || !!argument || loginQuery !== undefined;
  useEffect(() => {
    if (!commandTrigger) return;
    void providerAuth.catalog().catch(() => {});
    void loadCommandCatalog().catch(() => {});
  }, [commandTrigger, loadCommandCatalog]);

  const suggestions = useMemo(() => {
    if (argument) {
      const query = argument[2].trim().toLowerCase();
      if (argument[1] === "thinking") {
        const ranked = levels
          .map(level => ({ level, score: scoreMatch(level, query) }))
          .filter(item => item.score > 0);
        if (query) ranked.sort((a, b) => b.score - a.score || a.level.length - b.level.length);
        return ranked.map(({ level, score }) => ({
          title: level, subtitle: settings.thinkingLevel === level ? t("当前") : settings.model,
          value: `/thinking ${level}`, score,
        }));
      }
      const models = availableCatalogModels(catalog);
      if (!query) {
        return models.map(model => ({ title: `${model.provider}/${model.id}`, subtitle: model.name, value: `/model ${model.provider}/${model.id}`, score: 1 }));
      }
      const rankedModels = models
        .map(model => {
          const full = `${model.provider}/${model.id}`;
          const score = Math.max(
            scoreMatch(model.id, query),
            scoreMatch(full, query),
            scoreMatch(model.name, query),
            `${full} ${model.name}`.toLowerCase().includes(query) ? 40 : 0,
          );
          return { model, full, score };
        })
        .filter(item => item.score > 0);
      rankedModels.sort((a, b) => b.score - a.score);
      return rankedModels.map(({ model, full, score }) => ({ title: full, subtitle: model.name, value: `/model ${full}`, score }));
    }
    const loginName = `${WEB_SEARCH_COMMAND} login`;
    const loginSuggestion = (score: number) => ({
      title: `/${loginName}`, subtitle: t("配置网页搜索 API 密钥"), value: `/${loginName}`, score,
    });
    if (completeWebSearchLogin) return [loginSuggestion(1)];
    if (completeAmbientHook && canAuthorHook) return [{ title: "/ambient hook", subtitle: t("编写项目事件 Hook"), value: "/ambient hook ", score: 1 }];

    const query = slashQuery(text);
    if (query === undefined) return [];
    const matched = mergeCommands(commands?.commands ?? [])
      .filter(command => (!modelNode || !['name', 'goal', 'bg'].includes(command.name)) && (canAuthorHook || command.name !== "ambienthook"))
      .map(command => ({
        title: `/${command.name}`, subtitle: command.name === "goal" ? t("执行任务并在结束前复查：/goal <任务>") : t(command.description ?? "Pi command"),
        value: `/${command.name} `, score: scoreMatch(command.name, query),
      }));
    if (hasWebSearch) matched.push(loginSuggestion(scoreMatch(loginName, query)));
    if (query) matched.sort((a, b) => b.score - a.score || a.title.length - b.title.length);
    return matched.filter(item => item.score > 0);
  }, [text, catalog, commands, settings.model, settings.thinkingLevel, modelNode, hasWebSearch, completeWebSearchLogin, completeAmbientHook, canAuthorHook]);

  const respond = async (id: string, response: Record<string, unknown>) => {
    const session = active.current;
    const request = session?.requests.find(request => request.id === id);
    if (!session || !request) return;
    const fields = { instance: session.instance, commandId: session.commandId,
      operation: 'respond', response: { type: 'extension_ui_response', id: request.id, ...response } };
    if (session.standalone) await runtimeService.extensionCommand({ repository: session.repository, ...fields });
    else await runtimeService.composerCommand({ runId: session.runId, node: session.node, ...fields });
    session.requests = session.requests.filter(item => item.id !== request.id);
    if (active.current === session) setUI([...session.requests]);
  };

  // Keep skills, templates, paths, and unrecognized slash text on the normal, durable prompt-submission path.
  const execute = async (text: string, options?: { hasAttachment?: boolean; busy?: boolean; isDraftCurrent?: () => boolean; fromFastToggle?: boolean }): Promise<"prompt" | "handled" | "menu"> => {
    const startedGeneration = generation.current;
    const isCurrent = () => generation.current === startedGeneration && identity.current === scopeKey;
    const command = parseSlashCommand(text);
    if (!command || command.name.startsWith("skill:")) return "prompt";
    const ensureNoAttachment = () => {
      if (options?.hasAttachment) throw new Error(t("Pi 指令不能携带附件，请先移除附件。"));
    };
    if (blockedCommands.has(command.name.toLowerCase())) {
      if (command.args) return "prompt";
      throw new Error(t("此指令由 Pi^n 管理，不支持在输入框中执行。"));
    }
    if (command.name === 'bg' && modelNode) throw new Error(t('只有 Direct 和 Planner 支持后台任务。'));
    if (command.name === "goal") {
      // Goal starts inference. Submit through the Run, not a command-only worker
      // (which cannot send a user message or persist a conversation).
      if (modelNode) throw new Error(t("Compile 模式下请在 Planner 主对话中使用 /goal。"));
      ensureNoAttachment();
      if (!command.args) { setText("/goal "); return "menu"; }
      if (options?.busy) throw new Error(t("请等待当前任务结束后再使用 /goal。"));
      const { catalog } = await loadCommandCatalog();
      if (!isCurrent() || options?.isDraftCurrent?.() === false) return "menu";
      if (!catalog.commands.some(item => item.name === "goal" && item.source === "extension")) {
        throw new Error(t("当前会话未挂载 pi-goal-rail。请在设置 → Pi 全局扩展中添加该扩展。"));
      }
      return "prompt";
    }
    if (command.name === "ambienthook") {
      ensureNoAttachment();
      if (!commandRepository) throw new Error(t("请先在左侧工作区选择工作文件夹"));
      if (!authorHook) throw new Error(t("请在首页或主对话中创建 Ambient Hook。"));
      if (runId?.startsWith("pending-")) throw new Error(t("Direct 会话正在启动，请稍后再提交 Hook。"));
      if (!command.args) { setText(`${text} `); return "menu"; }
      // Only a submitted description allocates a Hook. Keep the command prefix
      // in the editable draft, never in the request sent to the writer.
      const draft = hookRetry.current?.text === text ? hookRetry.current.draft
        : await runtimeService.ambientHookDraft(commandRepository, runId);
      const { ambientHookPrompt } = await import("../services/ambientHook");
      if (!isCurrent() || options?.isDraftCurrent?.() === false) return "menu";
      if ((draft.currentRunId ?? "") !== (runId ?? "")) throw new Error(t("会话已切换，请重试。"));
      hookRetry.current = { text, draft };
      const accepted = await authorHook(ambientHookPrompt(draft, { description: command.args }), runId,
        { separateWriter: false, preserveLandingDraft: !!runId });
      if (!accepted) throw new Error(t("未能创建 Hook，请检查项目和模型设置。"));
      if (isCurrent()) hookRetry.current = null;
      return "handled";
    }
    if (command.name === "scoped-models") {
      ensureNoAttachment();
      if (command.args) throw new Error(t("使用 /scoped-models 打开全局模型可见性管理。"));
      setScopedModelsOpen(true);
      return "handled";
    }
    if (command.name === "name") {
      ensureNoAttachment();
      if (modelNode) throw new Error(t("节点对话框不支持 /name，请在主对话中使用 /name 重命名会话。"));
      if (!runId || runId.startsWith("pending-")) throw new Error(t("请先开始或打开一个对话，再使用 /name 重命名。"));
      const title = command.args.trim();
      if (!title) throw new Error(t("请输入对话名称，例如：/name 新名称"));
      if (context?.rename) {
        await context.rename(runId, title);
      } else {
        await runtimeService.composerRename({ runId, title });
      }
      if (isCurrent()) showNotice(t("已重命名对话：{0}", title), AUTO_DISMISS_NOTICE_MS);
      return "handled";
    }
    if (command.name === "model" || command.name === "thinking") {
      ensureNoAttachment();
      if (!context) throw new Error(t("模型配置尚未就绪。"));
      if (!command.args) { setText(`/${command.name} `); return "menu"; }
      const envKey = command.name === "model" ? role : `${role}Thinking`;
      if (context.envOverrides[envKey]) throw new Error(t("此配置由环境变量覆盖，请先移除环境变量。"));
      const fresh = await providerAuth.catalog();
      // Settings can change while this catalog read is pending without changing
      // the conversation scope. Never save a patch built from the old selection
      // over that newer edit; leave the command as a draft for an explicit retry.
      if (!isCurrent() || settingsIdentity.current !== settingsKey) return "menu";
      let patch;
      if (command.name === "model") {
        const matches = availableCatalogModels(fresh).filter(model => `${model.provider}/${model.id}` === command.args || model.id === command.args);
        if (matches.length !== 1) throw new Error(t("请选择唯一且可用的 provider/model。"));
        const selected = matches[0];
        const modelKey = `${selected.provider}/${selected.id}`;
        const remembered = !context.envOverrides[`${role}Thinking`]
          ? resolveRememberedThinkingLevel(selected)
          : null;
        const next = normalizeModelThinkingLevels(updateRoleModelConfig(context.config, role, {
          ...settings,
          model: modelKey,
          ...(remembered ? { thinkingLevel: remembered } : {}),
        }), fresh);
        patch = roleModelConfig(next, role);
      } else {
        const supported = fresh.models.find(model => `${model.provider}/${model.id}` === settings.model)?.thinkingLevels;
        if (!supported?.length) throw new Error(t("无法读取当前模型的思考等级，请刷新 Provider 配置。"));
        if (!supported.includes(command.args as ThinkingLevel)) throw new Error(t("当前模型不支持此思考等级。"));
        patch = { ...settings, thinkingLevel: command.args as ThinkingLevel };
      }
      await context.save({ runId, node: modelNode, role }, patch);
      if (command.name === "thinking" && settings.model && patch.thinkingLevel) {
        rememberModelThinkingLevel(settings.model, patch.thinkingLevel);
      }
      if (isCurrent()) showNotice(t("已更新当前会话配置；正在执行的调用保持不变，后续调用使用新配置。"), AUTO_DISMISS_NOTICE_MS);
      return isCurrent() ? "handled" : "menu";
    }
    // A running background job keeps its original RPC owner. A failed catalog read
    // must not redirect /bg to a fresh process with an empty registry.
    const backgroundCommand = command.name === 'bg';
    const liveJobs = backgroundCommand && !!runId && (options?.busy || /^stop(?:\s|$)/i.test(command.args));
    const requiresHistory = command.name === "compact"
      || (!command.args && ["session", "stats", "copy"].includes(command.name));
    const speedCommand = command.name === 'fast' || command.name === 'ultra';
    const timeoutCommand = command.name === 'timeout';
    const timeoutPluginCommand = backgroundCommand || timeoutCommand;
    const notify = (event: ExtensionUIRequest) => {
      // The bolt already confirms a successful toggle. Keep warnings and errors visible.
      if (options?.fromFastToggle && event.notifyType === 'info') return;
      showNotice(event.message ?? event.error ?? '');
    };
    // Prefer a real /codex command. Accept the spaced spelling only when the
    // corresponding speed extension is registered, never as a built-in toggle.
    const findCommand = (items: PiCommandCatalog['commands']) => items.find(item => item.name === command.name)
      ?? (command.name === 'codex' && /^(fast|ultrafast)$/.test(command.args)
        ? items.find(item => item.source === 'extension' && item.name === `codex-${command.args}`) : undefined);
    const cachedMatch = commandResult && findCommand(commandResult.catalog.commands);
    const mayUpgradeToActive = Boolean(runId && !runId.startsWith("pending-") && commandResult?.standalone);
    if (commandResultFresh && !requiresHistory && !speedCommand && !timeoutPluginCommand && !mayUpgradeToActive && (!cachedMatch || cachedMatch.source === "prompt")) {
      return "prompt";
    }
    const knownExtensionCommand = Boolean(cachedMatch && cachedMatch.source !== "prompt");
    const hadDraft = home && extensionDraftIds.has(draftKey);
    let resolved: CommandCatalog;
    try {
      resolved = await loadCommandCatalog();
    } catch (error) {
      if (!isCurrent() || catalogIdentity.current !== catalogKey) return 'menu';
      if (error instanceof ExpiredHomeSession) throw error;
      if (timeoutPluginCommand || requiresHistory || speedCommand || knownExtensionCommand || hadDraft) throw new Error(t('扩展指令加载失败，请重试。'));
      return "prompt";
    }
    if (!isCurrent() || (resolved.standalone && catalogIdentity.current !== catalogKey)) return 'menu';
    if (liveJobs && resolved.standalone) throw new Error(t('扩展指令加载失败，请重试。'));
    const available = resolved.catalog;
    const registeredItem = findCommand(available.commands);
    if (speedCommand && !registeredItem) {
      throw new Error(t('当前会话未挂载 pi-n-fast。请先在设置 → Pi 全局扩展中添加该扩展。'));
    }
    const commandText = registeredItem && registeredItem.name !== command.name ? `/${registeredItem.name}` : text;
    const registered = Boolean(registeredItem && registeredItem.source !== "prompt");
    if (timeoutPluginCommand && !registered) {
      if (backgroundCommand) throw new Error(t('当前会话无法使用 /bg。Direct 和 Planner 可用它管理 Code Mode 后台脚本或 pi-simple-timeout 的后台 Bash 任务。'));
      throw new Error(t('当前会话无法使用 /timeout。请启用 pi-simple-timeout。'));
    }
    if (!registered && !requiresHistory) return "prompt";
    ensureNoAttachment();
    if (requiresHistory && resolved.standalone) throw new Error(t('此 Pi 指令需要活动会话，请先开始对话。'));
    // The main Direct composer also has a node, but shares its Run preference
    // with Planner. Only a Compile node needs a separate saved Pi session ID.
    if (timeoutCommand && resolved.standalone && (runId?.startsWith("pending-") || (modelNode && (!runId || !nodeSessionId)))) {
      throw new Error(t('此 Pi 指令需要活动会话，请先开始对话。'));
    }
    const repository = commandRepository;
    if (active.current) {
      const previous = active.current;
      active.current = null;
      setUI([]);
      void cancelDialogs(previous, previous.requests.splice(0));
    }
    if (resolved.standalone) {
      const session: CommandSession = { standalone: true, repository, runId: runId ?? '', node, instance: available.instance,
        commandId: createUuid(), requests: [] };
      active.current = session;
      const fields = { repository, instance: session.instance, commandId: session.commandId };
      let editorChanged = false;
      try {
        if (home && resolved.draftId) {
          menuDraft.current = undefined;
          extensionDraftIds.set(draftKey, resolved.draftId);
        }
        await runtimeService.extensionCommand({ ...fields, operation: 'execute', model: settings.model, home, nodeScope: !!modelNode, mode: commandMode,
          // The Planner may be idle while the rest of the graph is running.
          ...(speedCommand && runId && !runId.startsWith('pending-') && !modelNode
            ? { fastRunId: runId } : {}),
          ...(timeoutCommand && runId
            ? { timeoutRunId: runId, timeoutNodeSessionId: modelNode ? nodeSessionId : undefined } : {}),
          draftId: resolved.draftId, text: commandText });
        while (isCurrent() && active.current === session) {
          const state = await runtimeService.extensionCommand<StandaloneCommandState>({ ...fields, operation: 'poll' });
          if (!isCurrent() || active.current !== session) return 'menu';
          for (const event of state.events) {
            if (isDialog(event)) session.requests.push(event);
            else if (event.method === 'set_editor_text') { editorChanged = true; setText(event.text ?? ''); }
            else if (event.method === 'notify') notify(event);
            else if (event.method === 'setStatus' && event.statusText) showNotice(event.statusText);
            else if (event.method === 'setWidget' && event.widgetLines?.length) showNotice(event.widgetLines.join('\n'));
          }
          setUI([...session.requests]);
          if (state.status === 'failed') throw new Error(state.error);
          if (state.status !== 'pending') {
            if (speedCommand && state.status === 'complete') setSpeedRevision(value => value + 1);
            if (command.name === "reload" && isCurrent()) setRefreshRevision(value => value + 1);
            return editorChanged ? 'menu' : 'handled';
          }
          await new Promise(resolve => setTimeout(resolve, 200));
        }
        return 'menu';
      } finally {
        void cancelDialogs(session, session.requests.splice(0));
        if (active.current === session) { active.current = null; setUI([]); }
      }
    }
    if (!runId) throw new Error(t("此 Pi 指令需要活动会话，请先开始对话。"));
    const session = { runId, node, instance: available.instance, commandId: createUuid(), requests: [] as ExtensionUIRequest[] };
    active.current = session;
    let polling: Promise<void> | null = null;
    let editorChanged = false;
    const poll = (): Promise<void> => {
      // A command-ID fence lets an abandoned invocation drain/cancel only its
      // own dialogs, even after another composer reuses this Pi instance.
      if (polling) return polling;
      polling = (async () => {
        try {
          const events = await runtimeService.composerCommand<ExtensionUIRequest[]>({ runId, node, instance: session.instance, commandId: session.commandId, operation: "poll" });
          if (active.current !== session || !isCurrent()) {
            await cancelDialogs(session, events);
            return;
          }
          for (const event of events) {
            if (isDialog(event)) session.requests.push(event);
            else if (event.method === "set_editor_text") { editorChanged = true; setText(event.text ?? ""); }
            else if (event.method === "notify" || event.type === "extension_error") notify(event);
            else if (event.method === "setStatus" && event.statusText) showNotice(event.statusText);
            else if (event.method === "setWidget" && event.widgetLines?.length) showNotice(event.widgetLines.join("\n"));
            // Arbitrary terminal component factories have no browser equivalent.
          }
          setUI([...session.requests]);
        } finally { polling = null; }
      })();
      return polling;
    };
    const timer = setInterval(() => { void poll().catch(() => {}); }, 200);
    try {
      const result = await runtimeService.composerCommand({ runId, node, instance: session.instance, commandId: session.commandId, operation: "execute", text: commandText });
      // Join an earlier read, then drain events emitted immediately before
      // the command acknowledgement (notifications/editor replacement).
      await poll().catch(() => {});
      await poll().catch(() => {});
      if (isCurrent() && ["stats", "session"].includes(command.name)) showNotice(JSON.stringify(result, null, 2));
      if (isCurrent() && command.name === "copy") {
        const value = (result as { text?: string | null })?.text;
        if (!value) throw new Error(t("当前会话还没有可复制的回复。"));
        const copied = await copyTextToClipboard(value);
        if (!copied) throw new Error(t("复制提示词失败，请检查剪贴板权限。"));
        if (isCurrent()) showNotice(t("已复制"), AUTO_DISMISS_NOTICE_MS);
      }
      if (speedCommand && isCurrent()) setSpeedRevision(value => value + 1);
      if (command.name === "reload" && isCurrent()) setRefreshRevision(value => value + 1);
      return editorChanged || !isCurrent() ? "menu" : "handled";
    } finally {
      clearInterval(timer);
      void cancelDialogs(session, session.requests.splice(0));
      if (active.current === session) { active.current = null; setUI([]); }
    }
  };
  return { suggestions, argumentMode: !!argument || completeWebSearchLogin || completeAmbientHook, execute, ui: ui[0], respond, notice,
    fastRevision: selectionRevision + speedRevision,
    fastAvailable: !commands || commands.commands.some(item => item.name === 'fast' && item.source === 'extension'),
    commandsLoading: commandCatalog.key === catalogKey && commandCatalog.loading,
    commandsError: commandCatalog.key === catalogKey ? commandCatalog.error : '',
    refreshCommands: () => { void loadCommandCatalog(true).catch(() => {}); },
    clearNotice, scopedModelsOpen, openScopedModels: () => setScopedModelsOpen(true), closeScopedModels: () => setScopedModelsOpen(false) };
}

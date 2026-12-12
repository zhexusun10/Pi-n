import { Fragment, useEffect, useState, useSyncExternalStore } from "react";
import { SlidersHorizontal, RefreshCw } from "lucide-react";
import { localizeError, t } from "../i18n";
import { COMPACT_BASH_OUTPUT_ID, MCP_AUTO_CODEMODE_ID, piExtensions, type ProjectMcpCatalog } from "../services/piExtensions";

function ProjectMcpServers({ repository }: { repository: string }) {
  const [list, setList] = useState<ProjectMcpCatalog | null>(null);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    if (!repository) return;
    const controller = new AbortController();
    setError("");
    setList(null);
    piExtensions.projectMcpCatalog(repository, controller.signal).then(
      result => { if (!controller.signal.aborted) setList(result); },
      reason => { if (!controller.signal.aborted) setError(String(reason)); },
    );
    return () => controller.abort();
  }, [repository, refresh]);
  const scopes = { global: t("全局 Pi"), dedicated: t("Pi-n 专用"), project: t("当前项目") };
  return <div className="project-mcp-settings">
    <div className="settings-card-title">
      <h5>{t("当前项目的 MCP 服务")}</h5>
      {repository && <button type="button" className="icon-button" aria-label={t("刷新 MCP 服务清单")}
        onClick={() => setRefresh(value => value + 1)}><RefreshCw size={14} /></button>}
    </div>
    <p className="section-desc">{t("查看此项目在 Direct 中使用的 MCP 配置。来源从左到右优先级升高。")}</p>
    {!repository ? <p className="section-desc">{t("请选择项目以查看 MCP 服务。")}</p>
      : error ? <p role="alert" className="settings-language-error">{localizeError(error)}</p>
      : !list ? <p role="status" className="section-desc">{t("正在读取 MCP 配置…")}</p>
      : <>
        {list.errorCount > 0 && <p role="alert" className="settings-language-error">{t("发现 {0} 个 MCP 配置问题，请检查 mcp.json。", String(list.errorCount))}</p>}
        {list.servers.length ? <ul className="project-mcp-servers settings-group-surface">
          {list.servers.map(server => <li key={server.name}>
            <span><strong>{server.name}</strong><small>{server.sources.map(source => scopes[source]).join(" → ")}</small></span>
            <span>{server.enabled ? t("已启用") : t("已停用")}</span>
          </li>)}
        </ul> : <p className="section-desc">{t("此项目没有可列出的 MCP 服务。")}</p>}
      </>}
  </div>;
}

export function HarnessSettings({ disabled, repository }: { disabled: boolean; repository: string }) {
  const { catalog, changes } = useSyncExternalStore(piExtensions.subscribeSettings, piExtensions.getSettingsSnapshot, piExtensions.getSettingsSnapshot);
  const [loadError, setLoadError] = useState("");
  useEffect(() => {
    let active = true;
    void piExtensions.catalog().catch(error => { if (active) setLoadError(String(error)); });
    return () => { active = false; };
  }, []);
  const preferences = [
    { id: MCP_AUTO_CODEMODE_ID, value: catalog?.mcpAutoCodemode, label: t("为 MCP 自动启用 Code Mode"),
      description: t("一个启用的 MCP 服务即可触发，模型可以在脚本中组合调用。关闭后默认使用工具搜索。mcp.json 中的显式配置优先。") },
    { id: COMPACT_BASH_OUTPUT_ID, value: catalog?.compactBashOutput, label: t("限制 Bash 输出"),
      description: t("限制Bash返回给模型的日志长度，优化上下文窗口，从Pi默认的40kib到20kib。截断时agent可从临时文件取回完整输出。") },
  ];
  const update = (id: string, value: boolean) => {
    void piExtensions.setEnabled(id, value).catch(() => {});
  };
  return <section className="settings-card" aria-labelledby="harness-settings-title">
    <div className="settings-card-title">
      <SlidersHorizontal size={16} /><h4 id="harness-settings-title">{t("Harness 设置")}</h4>
    </div>
    <p className="section-desc">{t("以下默认设置适用于 Direct 和 Compile 的新会话。")}</p>
    <div className="settings-group-surface">
      {preferences.map(({ id, value, label, description }) => {
        const change = changes.get(id);
        const saving = !!change && !change.error;
        return <Fragment key={id}>
          <label className="settings-toggle-row">
            <span><strong>{label}</strong><small>{description}</small></span>
            <input type="checkbox" disabled={disabled || saving || value === undefined}
              checked={saving ? change.enabled : value ?? true} onChange={event => update(id, event.target.checked)} />
          </label>
          {change?.error && <p role="alert" className="settings-language-error">{localizeError(change.error)}{" "}
            {change.retryable && <button type="button" className="secondary" disabled={disabled}
              onClick={() => update(id, change.enabled)}>{t("重试")}</button>}
          </p>}
        </Fragment>;
      })}
    </div>
    {!catalog && loadError && <p role="alert" className="settings-language-error">{localizeError(loadError)}{" "}
      <button type="button" className="secondary" disabled={disabled}
        onClick={() => void piExtensions.catalog(true).catch(error => setLoadError(String(error)))}>{t("重试")}</button>
    </p>}
    {catalog?.compactBashOutput !== undefined && <ProjectMcpServers key={repository} repository={repository} />}
  </section>;
}

import { useEffect, useState, useSyncExternalStore } from "react";
import { SlidersHorizontal } from "lucide-react";
import { SettingsRefreshButton } from "./ui/SettingsRefreshButton";
import { localizeError, t } from "../i18n";
import { MCP_AUTO_CODEMODE_ID, piExtensions, type ProjectMcpCatalog } from "../services/piExtensions";

function ProjectMcpServers({ repository, preference }: { repository: string; preference: boolean }) {
  const [list, setList] = useState<ProjectMcpCatalog | null>(null);
  const [error, setError] = useState("");
  const [refreshing, setRefreshing] = useState(true);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    if (!repository) return;
    setRefreshing(true);
    const controller = new AbortController();
    piExtensions.projectMcpCatalog(repository, controller.signal).then(
      result => {
        if (controller.signal.aborted) return;
        setList(result);
        setError("");
      },
      reason => { if (!controller.signal.aborted) setError(String(reason)); },
    ).finally(() => { if (!controller.signal.aborted) setRefreshing(false); });
    return () => controller.abort();
  }, [repository, preference, revision]);
  const scopes = { global: t("全局 Pi"), dedicated: t("Pi-n 专用"), project: t("当前项目") };
  const modes = { codemode: "Code Mode", deferred: t("工具搜索"), direct: t("直接调用"), hidden: t("已隐藏") };
  return <div className="project-mcp-settings">
    <div className="settings-card-title">
      <h5>{t("当前项目的 MCP 服务（Direct 配置预览）")}</h5>
      {repository && <SettingsRefreshButton label={t("刷新 MCP 服务清单")} busy={refreshing}
        onRefresh={() => setRevision(current => current + 1)} />}
    </div>
    {!repository && <p className="section-desc">{t("请选择项目以查看 MCP 服务。")}</p>}
    {error && <p role="alert" className="settings-language-error">{localizeError(error)}</p>}
    {list && <>
        {list.errorCount > 0 && <p role="alert" className="settings-language-error">{t("发现 {0} 个 MCP 配置问题，请检查 mcp.json。", String(list.errorCount))}</p>}
        {list.policySource && <p className="section-desc">
          {list.autoEnableCodemode
            ? t("{0} 的 mcp.json 指定自动启用 Code Mode，优先于上方设置。", scopes[list.policySource])
            : t("{0} 的 mcp.json 指定不自动启用 Code Mode，优先于上方设置。", scopes[list.policySource])}
        </p>}
        {list.needsManualDiscovery && <p role="alert" className="settings-language-error">
          {t("部分工具需要 Code Mode。请手动启用 Code Mode，或在 mcp.json 中将这些工具的 exposure 或 toolExposure 设为 deferred，以便通过工具搜索调用。")}
        </p>}
        {list.servers.length ? <ul className="project-mcp-servers settings-group-surface">
          {list.servers.map(server => <li key={server.name}>
            <span>
              <strong>{server.name}</strong>
              <small>{server.sources.map(source => scopes[source]).join(" → ")} · {modes[server.exposure]}
                {server.hasToolOverrides && <> · {t("工具有单独配置")}</>}
              </small>
            </span>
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
  const value = catalog?.mcpAutoCodemode;
  const change = changes.get(MCP_AUTO_CODEMODE_ID);
  const saving = !!change && !change.error;
  const update = (enabled: boolean) => {
    void piExtensions.setEnabled(MCP_AUTO_CODEMODE_ID, enabled).catch(() => {});
  };
  return <section className="settings-card" aria-labelledby="harness-settings-title">
    <div className="settings-card-title">
      <SlidersHorizontal size={16} /><h4 id="harness-settings-title">{t("Harness 设置")}</h4>
    </div>
    <p className="section-desc">{t("以下默认设置适用于 Direct 和 Compile 的新会话。")}</p>
    <div className="settings-group-surface">
      <label className="settings-toggle-row">
        <span><strong>{t("为 MCP 自动启用 Code Mode")}</strong>
          <small>{t("开启后，模型可用脚本组合调用 MCP 工具。关闭后默认使用工具搜索。mcp.json 中的显式配置优先。")}</small></span>
        <input type="checkbox" disabled={disabled || saving || value === undefined}
          checked={saving ? change.enabled : value ?? true} onChange={event => update(event.target.checked)} />
      </label>
      {change?.error && <p role="alert" className="settings-language-error">{localizeError(change.error)}{" "}
        {change.retryable && <button type="button" className="secondary" disabled={disabled}
          onClick={() => update(change.enabled)}>{t("重试")}</button>}
      </p>}
    </div>
    {!catalog && loadError && <p role="alert" className="settings-language-error">{localizeError(loadError)}{" "}
      <button type="button" className="secondary" disabled={disabled}
        onClick={() => void piExtensions.catalog(true).catch(error => setLoadError(String(error)))}>{t("重试")}</button>
    </p>}
    {value !== undefined && <ProjectMcpServers key={repository} repository={repository} preference={value} />}
  </section>;
}

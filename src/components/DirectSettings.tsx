import { useEffect, useState, useSyncExternalStore } from "react";
import { MessageSquare } from "lucide-react";
import { localizeError, t } from "../i18n";
import { MCP_AUTO_CODEMODE_ID, piExtensions } from "../services/piExtensions";

export function DirectSettings({ disabled }: { disabled: boolean }) {
  const { catalog, changes } = useSyncExternalStore(piExtensions.subscribeSettings, piExtensions.getSettingsSnapshot, piExtensions.getSettingsSnapshot);
  const [loadError, setLoadError] = useState("");
  useEffect(() => {
    let active = true;
    void piExtensions.catalog().catch(error => { if (active) setLoadError(String(error)); });
    return () => { active = false; };
  }, []);
  const change = changes.get(MCP_AUTO_CODEMODE_ID);
  const saving = !!change && !change.error;
  const enabled = saving ? change.enabled : catalog?.mcpAutoCodemode;
  const update = (value: boolean) => {
    void piExtensions.setEnabled(MCP_AUTO_CODEMODE_ID, value).catch(() => {});
  };
  return <section className="settings-card" aria-labelledby="direct-settings-title">
    <div className="settings-card-title">
      <MessageSquare size={16} /><h4 id="direct-settings-title">{t("Direct 模式设置")}</h4>
    </div>
    <div className="settings-group-surface">
      <label className="settings-toggle-row">
        <span>
          <strong>{t("为 MCP 自动启用 Code Mode")}</strong>
          <small>{t("适用于 Direct 和 Compile 中使用 MCP 的新会话。一个启用的 MCP 服务即可触发。关闭后默认使用工具搜索。mcp.json 中的显式配置优先。")}</small>
        </span>
        <input type="checkbox" disabled={disabled || saving || enabled === undefined}
          checked={enabled ?? true} onChange={event => update(event.target.checked)} />
      </label>
    </div>
    {!catalog && loadError && <p role="alert" className="settings-language-error">{localizeError(loadError)}{" "}
      <button type="button" className="secondary" disabled={disabled}
        onClick={() => void piExtensions.catalog(true).catch(error => setLoadError(String(error)))}>{t("重试")}</button>
    </p>}
    {change?.error && <p role="alert" className="settings-language-error">{localizeError(change.error)}{" "}
      {change.retryable && <button type="button" className="secondary" disabled={disabled}
        onClick={() => update(change.enabled)}>{t("重试")}</button>}
    </p>}
  </section>;
}

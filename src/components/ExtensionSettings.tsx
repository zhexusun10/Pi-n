import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { Puzzle, Plus, Trash2, RefreshCw, LockKeyhole } from 'lucide-react';
import { t, localizeError } from '../i18n';
import { piExtensions, type PiExtension } from '../services/piExtensions';
import { SearchSettingsDialog, searchRouteLabel } from './WebSearchSettings';
import './ExtensionSettings.css';

const WEB_SEARCH_ID = 'npm:pi-better-web-search';

export function ExtensionItem({ extension, disabled, onToggle, statusNote, error, onRetry, onConfigure }: {
  extension: PiExtension; disabled: boolean; onToggle: (extension: PiExtension) => void; statusNote?: string;
  error?: string; onRetry?: () => void; onConfigure?: () => void;
}) {
  const bundledDescriptions: Record<string, string> = {
    'npm:pi-trim': t('精简冗余系统提示词，节省 Token 消耗，让模型更专注于你的任务。'),
    'npm:pi-continuity': t('自动从流式中断、网络波动或额度限制中无缝恢复，让长任务稳定跑完。'),
    'npm:pi-simple-timeout': t('为 Bash 命令设置默认超时（180 秒），避免任务卡死。'),
    'npm:pi-better-web-search': t('搜索网页并抓取链接内容。'),
  };
  const description = extension.bundled
    ? `${extension.source}${bundledDescriptions[extension.id] ? ` · ${bundledDescriptions[extension.id]}` : ''}`
    : `${extension.source} · ${extension.path}`;
  return <li className="extension-settings-row">
    <div>
      <strong>{extension.name}</strong>
      <code>{description}</code>
      {statusNote && <p role="status" className="extension-settings-status-note">{statusNote}</p>}
      {error && <p role="alert" className="settings-language-error">{localizeError(error)}{' '}
        {onRetry && <button className="secondary" type="button" disabled={disabled} onClick={onRetry}>{t('重试')}</button>}
      </p>}
    </div>
    {onConfigure && <button type="button" className="secondary" disabled={disabled} onClick={onConfigure}
      aria-label={t('配置 Web Search')}>{t('配置')}</button>}
    {extension.required ? <span className="extension-settings-required" role="img" aria-label={t('始终启用，不可移除')}>
      <LockKeyhole size={14} aria-hidden="true" />
    </span> : <button type="button" className="secondary" disabled={disabled} onClick={() => onToggle(extension)}
      aria-label={t('{0}扩展 {1}', extension.enabled ? t('移除') : t('添加'), extension.name)}>
      {extension.enabled ? <Trash2 size={14} /> : <Plus size={14} />}{extension.enabled ? t('移除') : t('添加')}
    </button>}
  </li>;
}

export function ExtensionSettings({ disabled = false }: { disabled?: boolean }) {
  const { catalog, changes } = useSyncExternalStore(piExtensions.subscribeSettings, piExtensions.getSettingsSnapshot, piExtensions.getSettingsSnapshot);
  const [refreshing, setRefreshing] = useState(true);
  const [error, setError] = useState('');
  const [searchOpen, setSearchOpen] = useState(false);
  const mounted = useRef(false);
  const refresh = useCallback(async () => {
    setRefreshing(true);
    setError('');
    try { await piExtensions.catalog(true); }
    catch (err) { if (mounted.current) setError(String(err)); }
    finally { if (mounted.current) setRefreshing(false); }
  }, []);
  useEffect(() => {
    mounted.current = true;
    void refresh();
    return () => { mounted.current = false; };
  }, [refresh]);
  const update = (extension: PiExtension, options?: { keenablePublic?: boolean }) => {
    const current = piExtensions.getSettingsSnapshot();
    const row = current.catalog?.extensions.find(item => item.id === extension.id);
    const change = current.changes.get(extension.id);
    if (disabled || !row || row.required || row.enabled !== extension.enabled || (change && !change.error)) return;
    // The shared Settings snapshot publishes both the preview and any row error.
    void piExtensions.setEnabled(row.id, !row.enabled, options).catch(() => {});
  };
  const extensions = catalog?.extensions.map(extension => {
    const change = changes.get(extension.id);
    return change && !change.error ? { ...extension, enabled: change.enabled } : extension;
  }) ?? [];
  const list = (enabled: boolean) => extensions.filter(extension => extension.enabled === enabled).map(extension => {
    const change = changes.get(extension.id);
    const saving = !!change && !change.error;
    return <ExtensionItem
      key={extension.id} extension={extension} disabled={saving || disabled} onToggle={update}
      error={change?.error}
      onRetry={change?.retryable && change.enabled !== extension.enabled ? () => update(extension, change) : undefined}
      onConfigure={extension.id === WEB_SEARCH_ID ? () => setSearchOpen(true) : undefined}
      statusNote={!saving && extension.id === WEB_SEARCH_ID && extension.enabled && catalog?.searchSettings
        ? t('搜索首选 {0} · 抓取首选 {1}', searchRouteLabel(catalog.searchSettings, 'search'), searchRouteLabel(catalog.searchSettings, 'fetch'))
        : undefined}
    />;
  });
  return <section className="settings-card extension-settings" aria-labelledby="extension-settings-title">
    <div className="settings-card-title">
      <Puzzle size={16} /><h4 id="extension-settings-title">{t('Pi 全局扩展')}</h4>
      <button type="button" className="icon-button" aria-label={t('刷新扩展')} disabled={refreshing || disabled} onClick={() => void refresh()}><RefreshCw size={14} /></button>
    </div>
    <p className="section-desc">{t('按需启用内置与全局扩展，增强 Agent 能力；移除仅在 Pi^n 中停用，不会卸载原扩展。')}</p>
    {refreshing && !catalog && <p role="status" className="section-desc">{t('正在读取扩展…')}</p>}
    {error && <p role="alert" className="settings-language-error">{localizeError(error)}</p>}
    {catalog && <>
      <h5>{t('已启用')}</h5>
      <ul>{list(true)}</ul>
      {!extensions.some(extension => extension.enabled) && <p className="section-desc">{t('暂无已启用的扩展')}</p>}
      <h5>{t('待选扩展')}</h5>
      <ul>{list(false)}</ul>
      {!extensions.some(extension => !extension.enabled) && <p className="section-desc">{t('暂无待选扩展')}</p>}
    </>}
    {searchOpen && <SearchSettingsDialog onClose={() => setSearchOpen(false)}
      extensionEnabled={extensions.some(e => e.id === WEB_SEARCH_ID && e.enabled)}/>}
  </section>;
}

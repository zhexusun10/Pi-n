import { useCallback, useEffect, useId, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { Puzzle, Plus, Trash2, RefreshCw, LockKeyhole, Globe, ExternalLink } from 'lucide-react';
import { t, localizeError } from '../i18n';
import { MCP_AUTO_CODEMODE_ID, piExtensions, type PiExtension } from '../services/piExtensions';
import { useDialogFocus } from '../hooks/useDialogFocus';
import './ExtensionSettings.css';

const WEB_SEARCH_ID = 'npm:pi-better-web-search';
const KEENABLE_API_KEYS_URL = 'https://docs.keenable.ai/api-keys';

export function ExtensionItem({ extension, disabled, onToggle, statusNote, error, onRetry }: {
  extension: PiExtension; disabled: boolean; onToggle: (extension: PiExtension) => void; statusNote?: string;
  error?: string; onRetry?: () => void;
}) {
  const bundledDescriptions: Record<string, string> = {
    'npm:pi-trim': t('精简冗余系统提示词，节省 Token 消耗，让模型更专注于你的任务。'),
    'npm:pi-continuity': t('自动从流式中断、网络波动或额度限制中无缝恢复，让长任务稳定跑完。'),
    'npm:pi-simple-timeout': t('为 Bash 命令设置默认超时（180 秒），避免任务卡死。'),
    'npm:pi-better-web-search': t('提供网页搜索与内容抓取能力，默认启用 Keenable 公共端点。'),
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
    {extension.required ? <span className="extension-settings-required" role="img" aria-label={t('始终启用，不可移除')}>
      <LockKeyhole size={14} aria-hidden="true" />
    </span> : <button type="button" className="secondary" disabled={disabled} onClick={() => onToggle(extension)}
      aria-label={t('{0}扩展 {1}', extension.enabled ? t('移除') : t('添加'), extension.name)}>
      {extension.enabled ? <Trash2 size={14} /> : <Plus size={14} />}{extension.enabled ? t('移除') : t('添加')}
    </button>}
  </li>;
}

export function KeenablePublicDialog({ open, busy, onCancel, onEnableOnly, onUsePublic }: {
  open: boolean;
  busy: boolean;
  onCancel: () => void;
  onEnableOnly: () => void;
  onUsePublic: () => void;
}) {
  const reduceMotion = useReducedMotion();
  const titleId = useId();
  const messageId = useId();
  const detailId = useId();
  const dialogRef = useDialogFocus<HTMLDivElement>({
    open,
    onClose: () => { if (!busy) onCancel(); },
    initialFocus: '.primary-btn',
  });

  if (!open) return null;

  const content = (
    <motion.div
      className="modal-backdrop confirm-backdrop extension-websearch-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      transition={{ duration: reduceMotion ? 0 : 0.16, ease: 'easeOut' }}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <motion.div
        className="confirm-dialog extension-websearch-dialog"
        ref={dialogRef}
        tabIndex={-1}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={`${messageId} ${detailId}`}
        initial={{ opacity: 0, scale: reduceMotion ? 1 : 0.96, y: reduceMotion ? 0 : 8 }}
        animate={{ opacity: 1, scale: 1, y: 0 }}
        exit={{ opacity: 0, scale: reduceMotion ? 1 : 0.97, y: reduceMotion ? 0 : 6 }}
        transition={{ duration: reduceMotion ? 0 : 0.18, ease: [0.16, 1, 0.3, 1] }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="confirm-header">
          <div className="confirm-icon-wrap">
            <Globe size={18} aria-hidden="true" />
          </div>
          <div className="confirm-texts">
            <h4 id={titleId}>{t('是否使用 Keenable 免费公共端点？')}</h4>
            <p id={messageId}>{t('启用 pi-better-web-search 后，可以直接使用 Keenable 的免费公共端点，无需配置 API Key 即可搜索和抓取网页。')}</p>
            <ul id={detailId} className="extension-websearch-notes">
              <li>{t('免费即用，且 Keenable 目前仍是综合效果最好的搜索 Provider。')}</li>
              <li>{t('公共端点的搜索信息公开，稳定性也不如私有 API Key，请勿发送敏感或隐私内容。')}</li>
              <li>
                {t('你也可以前往 Keenable 官网免费申请私有 API Key 进行替换：')}
                <a href={KEENABLE_API_KEYS_URL} target="_blank" rel="noopener noreferrer" className="extension-websearch-link">
                  docs.keenable.ai/api-keys
                  <ExternalLink size={12} aria-hidden="true" />
                </a>
              </li>
              <li>{t('选择使用公共端点后，一旦你配置了 Parallel、Keenable、Exa 或 Perplexity 任一专用搜索 API，系统会自动停止使用公共端点并切换到你的私有 API。')}</li>
            </ul>
          </div>
        </div>
        <div className="confirm-actions extension-websearch-actions">
          <button type="button" className="cancel-btn" disabled={busy} onClick={onCancel}>
            {t('取消')}
          </button>
          <button type="button" className="secondary-action-btn" disabled={busy} onClick={onEnableOnly}>
            {t('暂不使用，仅启用')}
          </button>
          <button type="button" className="primary-btn" disabled={busy} onClick={onUsePublic}>
            {t('使用免费公共端点')}
          </button>
        </div>
      </motion.div>
    </motion.div>
  );

  return typeof document === 'undefined' ? content : createPortal(content, document.body);
}

export function ExtensionSettings({ disabled = false }: { disabled?: boolean }) {
  const { catalog, changes } = useSyncExternalStore(piExtensions.subscribeSettings, piExtensions.getSettingsSnapshot, piExtensions.getSettingsSnapshot);
  const [refreshing, setRefreshing] = useState(true);
  const [error, setError] = useState('');
  const [pendingWebSearch, setPendingWebSearch] = useState<PiExtension | null>(null);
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
    if (row.id === WEB_SEARCH_ID && !row.enabled && options?.keenablePublic === undefined && !current.catalog?.webSearch?.hasDedicatedApi) {
      setPendingWebSearch(row);
      return;
    }
    // The shared Settings snapshot publishes both the preview and any row error.
    void piExtensions.setEnabled(row.id, !row.enabled, options).catch(() => {});
  };
  const confirmWebSearchEnable = (keenablePublic: boolean) => {
    const extension = pendingWebSearch;
    setPendingWebSearch(null);
    if (extension) update(extension, { keenablePublic });
  };
  const mcpChange = changes.get(MCP_AUTO_CODEMODE_ID);
  const mcpSaving = !!mcpChange && !mcpChange.error;
  const setMcpAutoCodemode = (enabled: boolean) => {
    void piExtensions.setEnabled(MCP_AUTO_CODEMODE_ID, enabled).catch(() => {});
  };
  const webSearchPublicActive = Boolean(catalog?.webSearch?.keenablePublic && !catalog?.webSearch?.hasDedicatedApi);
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
      statusNote={!saving && extension.id === WEB_SEARCH_ID && extension.enabled && webSearchPublicActive
        ? t('当前使用 Keenable 免费公共端点（配置 Parallel、Keenable、Exa 或 Perplexity API 后自动切换）')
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
    {catalog?.mcpAutoCodemode !== undefined && <div className="settings-group-surface">
      <label className="settings-toggle-row">
        <span>
          <strong>{t('为 MCP 自动启用 Code Mode')}</strong>
          <small>{t('新会话中，一个启用的 MCP 服务即可触发。关闭后默认通过工具搜索调用，mcp.json 中的显式配置优先。')}</small>
        </span>
        <input type="checkbox" disabled={disabled || mcpSaving}
          checked={mcpSaving ? mcpChange.enabled : catalog.mcpAutoCodemode}
          onChange={event => setMcpAutoCodemode(event.target.checked)} />
      </label>
      {mcpChange?.error && <p role="alert" className="settings-language-error">{localizeError(mcpChange.error)}{' '}
        {mcpChange.retryable && <button type="button" className="secondary" disabled={disabled}
          onClick={() => setMcpAutoCodemode(mcpChange.enabled)}>{t('重试')}</button>}
      </p>}
    </div>}
    {catalog && <>
      <h5>{t('已启用')}</h5>
      <ul>{list(true)}</ul>
      {!extensions.some(extension => extension.enabled) && <p className="section-desc">{t('暂无已启用的扩展')}</p>}
      <h5>{t('待选扩展')}</h5>
      <ul>{list(false)}</ul>
      {!extensions.some(extension => !extension.enabled) && <p className="section-desc">{t('暂无待选扩展')}</p>}
    </>}
    <AnimatePresence>
      {pendingWebSearch !== null && (
        <KeenablePublicDialog
          key="keenable-public-dialog"
          open={true}
          busy={disabled}
          onCancel={() => setPendingWebSearch(null)}
          onEnableOnly={() => confirmWebSearchEnable(false)}
          onUsePublic={() => confirmWebSearchEnable(true)}
        />
      )}
    </AnimatePresence>
  </section>;
}

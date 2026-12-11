import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { Globe, X } from 'lucide-react';
import { useDialogFocus } from '../hooks/useDialogFocus';
import { t, localizeError } from '../i18n';
import { piExtensions } from '../services/piExtensions';
import { configureSearch, readSearchSettings, type Phase, type SearchChange, type SearchProvider,
  type SearchProviderId, type WebSearchSettings } from '../services/webSearchSettings';

export function searchRouteLabel(settings: WebSearchSettings, phase: Phase) {
  const eligible = settings.providers.filter(p => p.available && (phase === 'search' || p.fetch));
  const preferred = settings.locked || settings[phase];
  const provider = preferred ? eligible.find(p => p.id === preferred) : eligible[0];
  if (provider) return provider.public ? t('Keenable 公共端点') : provider.name;
  if (preferred) {
    const saved = settings.providers.find(p => p.id === preferred);
    return saved ? t('{0}（按可用性回退）', saved.name) : preferred;
  }
  return t('随会话自动选择');
}

const keySource = (source: SearchProvider['source']) => {
  switch (source) {
    case 'local': return t('本地 Key');
    case 'global': return t('全局 Pi Key');
    case 'environment': return t('环境变量');
    default: return t('未配置 Key');
  }
};

export function SearchSettingsDialog({ onClose, extensionEnabled }: { onClose: () => void; extensionEnabled: boolean }) {
  const [settings, setSettings] = useState<WebSearchSettings | null>(null);
  const [pending, setPending] = useState<Exclude<SearchChange, { action: 'save_key' }> | { action: 'save_key' } | null>(null);
  const busy = pending !== null;
  const [error, setError] = useState('');
  const [attempt, setAttempt] = useState(0);
  const [editing, setEditing] = useState<SearchProviderId | null>(null);
  const [removing, setRemoving] = useState<SearchProviderId | null>(null);
  const [key, setKey] = useState('');
  const close = () => { if (!busy) onClose(); };
  const ref = useDialogFocus<HTMLDivElement>({ open: true, onClose: close, initialFocus: '.web-search-close' });
  useEffect(() => {
    const abort = new AbortController();
    readSearchSettings(abort.signal).then(value => {
      if (!abort.signal.aborted) { setSettings(value); piExtensions.rememberSearchSettings(value); }
    }).catch(err => { if (!abort.signal.aborted) setError(String(err)); });
    return () => abort.abort();
  }, [attempt]);
  const edit = (id: SearchProviderId | null) => { setKey(''); setRemoving(null); setEditing(id); };
  const save = async (change: SearchChange) => {
    setPending(change.action === 'save_key' ? { action: 'save_key' } : change);
    setError('');
    try {
      const value = await configureSearch(change);
      setSettings(value);
      piExtensions.rememberSearchSettings(value);
      if (change.action === 'save_key' || change.action === 'remove_key') edit(null);
    } catch (err) { setError(String(err)); }
    finally { setPending(null); }
  };
  return createPortal(<div className="modal-backdrop confirm-backdrop web-search-backdrop"
    onMouseDown={event => { if (event.target === event.currentTarget) close(); }}>
    <div className="web-search-dialog" role="dialog" aria-modal="true" aria-labelledby="web-search-heading" ref={ref} tabIndex={-1}>
      <header><Globe size={19}/><h3 id="web-search-heading">{t('Web Search 配置')}</h3>
        {busy && <span role="status" className="web-search-saving">{t('保存中…')}</span>}
        <button type="button" className="icon-button web-search-close" aria-label={t('关闭')} disabled={busy} onClick={close}><X size={17}/></button></header>
      <div className="web-search-body">
        {!extensionEnabled && <p className="web-search-notice">{t('扩展已停用。添加扩展后将使用以下配置。')}</p>}
        {error && <p role="alert" className="settings-language-error">{localizeError(error)}{' '}
          <button type="button" className="secondary" onClick={() => { setError(''); setSettings(null); setAttempt(n => n + 1); }}>{t('重新读取')}</button></p>}
        {!settings && !error && <p role="status">{t('正在读取搜索配置…')}</p>}
        {settings && <fieldset disabled={busy}>
          <section aria-label={t('公共端点')} className="web-search-public">
            <label><strong>{t('允许使用 Keenable 公共端点')}</strong>
              <input type="checkbox" checked={pending?.action === 'public' ? pending.value === true : settings.publicAllowed} onChange={e => void save({ action: 'public', value: e.target.checked })}/></label>
            <p>{t('免 Key 搜索和抓取。搜索词和网址可能公开，请勿提交敏感内容。')}</p>
            {settings.publicAllowed && !settings.providers.some(p => p.public) &&
              <p>{t('已授权公共端点。当前配置优先使用带 Key 的 API。')}</p>}
          </section>
          <section><h4>{t('首选服务商')}</h4>
            <p>{settings.locked ? t('{0} 独占搜索和抓取，失败时不会切换服务商。停用所有独占服务后会恢复原有偏好。', searchRouteLabel(settings, 'search'))
              : t('自动模式优先使用可用的独立 API，再按会话选择。手动首选不可用时可回退。')}</p>
            <div className="web-search-routes">{(['search', 'fetch'] as const).map(phase => {
              const options = settings.providers.filter(p => p.available && (phase === 'search' || p.fetch));
              const value = settings.locked || (pending?.action === 'route' && pending.phase === phase ? pending.value : settings[phase]) || '';
              const first = options[0];
              const autoLabel = first ? t('自动（{0}）', first.public ? t('Keenable 公共端点') : first.name) : t('自动');
              return <label key={phase}>{phase === 'search' ? t('网页搜索') : t('网页抓取')}
                <select value={value} disabled={!!settings.locked} onChange={e => void save({ action: 'route', phase, value: e.target.value as SearchProviderId || null })}>
                  <option value="">{autoLabel}</option>
                  {value && !options.some(p => p.id === value) && <option value={value}>{value} · {t('已存偏好')}</option>}
                  {options.map(p => <option key={p.id} value={p.id}>{p.public ? t('Keenable 公共端点') : p.name}</option>)}
                </select></label>;
            })}</div>
          </section>
          <section><h4>{t('独立搜索服务')}</h4><p>{t('Key 以受限文件权限保存在本机。Parallel 和 Octen 启用后独占两种操作，Parallel 优先。')}</p>
            <ul className="web-search-providers">{settings.providers.map(p => <li key={p.id} data-provider={p.id}>
              <div className="web-search-provider"><div><strong>{p.name}</strong>
                <small>{keySource(p.source)} · {p.fetch ? t('搜索与抓取') : t('仅搜索')}{p.public && ' · ' + t('公共端点')}</small></div>
                {p.source && <label className="web-search-enable"><input type="checkbox" aria-label={t('启用 {0}', p.name)} checked={pending?.action === 'enabled' && pending.provider === p.id ? pending.value === true : p.enabled}
                  onChange={e => void save({ action: 'enabled', provider: p.id, value: e.target.checked })}/>{t('启用')}</label>}
                <button type="button" className="secondary" onClick={() => edit(p.id)}>{p.source === 'local' ? t('替换 Key') : t('填写 Key')}</button>
                {p.source === 'local' && <button type="button" className="secondary" onClick={() => { edit(null); setRemoving(p.id); }}>{t('移除')}</button>}
              </div>
              {editing === p.id && <form className="web-search-editor" onSubmit={e => { e.preventDefault(); if (key.trim()) void save({ action: 'save_key', provider: p.id, value: key }); }}>
                <input type="password" aria-label={p.name + ' API Key'} placeholder={p.name + ' API Key'} value={key} onChange={e => setKey(e.target.value)}
                  maxLength={8192} autoComplete="new-password" autoFocus spellCheck={false}/>
                <button className="secondary" type="button" onClick={() => edit(null)}>{t('取消')}</button>
                <button className="primary-btn" type="submit" disabled={!key.trim()}>{t('保存')}</button>
              </form>}
              {removing === p.id && <div className="web-search-editor"><span>{t('移除 {0} 的本地 Key？', p.name)}</span>
                <button type="button" className="secondary" onClick={() => setRemoving(null)}>{t('取消')}</button>
                <button type="button" className="secondary" onClick={() => void save({ action: 'remove_key', provider: p.id })}>{t('确认移除')}</button></div>}
            </li>)}</ul>
          </section>
        </fieldset>}
      </div>
    </div>
  </div>, document.body);
}

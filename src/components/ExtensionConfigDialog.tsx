import { useId, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Loader2, X, type LucideIcon } from 'lucide-react';
import { useDialogFocus } from '../hooks/useDialogFocus';
import { t } from '../i18n';

export function ExtensionConfigDialog({ title, icon: Icon, enabled, busy, reading = false, onClose, children }: {
  title: string; icon: LucideIcon; enabled: boolean; busy: boolean; reading?: boolean; onClose: () => void; children: ReactNode;
}) {
  const heading = useId();
  const close = () => { if (!busy) onClose(); };
  const ref = useDialogFocus<HTMLDivElement>({ open: true, onClose: close, initialFocus: '.extension-config-close' });
  return createPortal(<div className="modal-backdrop confirm-backdrop extension-config-backdrop"
    onMouseDown={event => { if (event.target === event.currentTarget) close(); }}>
    <div className="extension-config-dialog" role="dialog" aria-modal="true" aria-busy={reading || busy} aria-labelledby={heading} ref={ref} tabIndex={-1}>
      <header>
        {reading || busy ? <Loader2 size={19} className="update-settings-spin" aria-hidden="true" /> : <Icon size={19} aria-hidden="true" />}
        <h3 id={heading}>{title}</h3>
        <button type="button" className="icon-button extension-config-close" aria-label={t('关闭弹窗')} disabled={busy} onClick={close}><X size={17}/></button>
      </header>
      <div className="extension-config-body">
        {!enabled && <p>{t('扩展已停用。添加扩展后将使用以下配置。')}</p>}
        {children}
      </div>
    </div>
  </div>, document.body);
}

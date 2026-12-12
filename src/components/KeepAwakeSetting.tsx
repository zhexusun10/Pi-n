import React, { useEffect, useId, useState } from "react";
import { t } from "../i18n";
import { getTauriInvoke } from "../services/apiBase";

interface KeepAwakeStatus {
  enabled: boolean;
  active: boolean;
}

export function KeepAwakeSetting({ disabled }: { disabled: boolean }) {
  const descId = useId();
  const [status, setStatus] = useState<KeepAwakeStatus | null>(null);
  const [pending, setPending] = useState<boolean | null>(null);
  const [failed, setFailed] = useState(false);
  const reading = !status && !failed;

  useEffect(() => {
    if (!reading) return;
    let disposed = false;
    const invoke = getTauriInvoke();
    if (!invoke) {
      setFailed(true);
      return;
    }
    void invoke<KeepAwakeStatus>("keep_awake_status").then(
      (value) => { if (!disposed) setStatus(value); },
      () => { if (!disposed) setFailed(true); },
    );
    return () => { disposed = true; };
  }, [reading]);

  async function change(enabled: boolean) {
    setPending(enabled);
    setFailed(false);
    try {
      const invoke = getTauriInvoke();
      if (!invoke) throw new Error("Desktop IPC unavailable");
      await invoke("set_keep_awake", { enabled });
      setStatus({ enabled, active: enabled });
    } catch {
      setFailed(true);
    } finally {
      setPending(null);
    }
  }

  const busy = pending !== null || reading;
  const locked = disabled || !status || busy;
  return (
    <>
      <label className={`settings-toggle-row${locked ? " is-disabled" : ""}`}>
        <span>
          <strong>{t("保持屏幕常亮")}</strong>
          <small id={descId}>
            {t("Pi^n 运行时阻止自动熄屏和休眠，避免 Agent 因休眠暂停。后台运行时也生效，会增加耗电。")}
          </small>
        </span>
        <input
          type="checkbox"
          data-testid="keep-awake-toggle"
          checked={pending ?? status?.enabled ?? false}
          disabled={locked}
          aria-describedby={descId}
          aria-busy={busy || undefined}
          onChange={(event) => void change(event.target.checked)}
        />
      </label>
      {(failed || (status?.enabled && !status.active)) && (
        <div className="update-settings-status-row is-error" role="alert">
          {failed
            ? t("无法读取或更改屏幕常亮设置，请重试。")
            : t("屏幕常亮未生效，请关闭后重新开启。")}
          {!status && (
            <button type="button" className="update-settings-secondary-btn" disabled={disabled} onClick={() => setFailed(false)}>
              {t("重试")}
            </button>
          )}
        </div>
      )}
    </>
  );
}

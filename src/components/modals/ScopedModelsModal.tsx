import { useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { motion, useIsPresent, useReducedMotion } from "motion/react";
import { Check, Loader2, SlidersHorizontal, X } from "lucide-react";
import { t } from "../../i18n";
import { availableCatalogModels } from "../../modelConfig";
import { providerAuth, type CacheKeyChange } from "../../services/providerAuth";
import { useDialogFocus } from "../../hooks/useDialogFocus";
import { dialogVeilMotion, largeDialogMotion } from "./dialogMotion";

const cacheOptions = [
  { mode: "auto", label: t("自动") },
  { mode: "enabled", label: t("发送") },
  { mode: "disabled", label: t("不发送") },
] as const;

export function ScopedModelsModal({ onClose }: { onClose: () => void }) {
  const reduceMotion = useReducedMotion();
  const isPresent = useIsPresent();
  const titleId = useId();
  const listId = useId();
  const [showCache, setShowCache] = useState(false);
  const catalog = useSyncExternalStore(providerAuth.subscribeCatalog, providerAuth.getCachedCatalog, () => null);
  const [changes, setChanges] = useState<Record<string, boolean>>({});
  const [cacheChanges, setCacheChanges] = useState<Record<string, CacheKeyChange>>({});
  const [loading, setLoading] = useState(!catalog);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const busyRef = useRef(false);
  const mounted = useRef(true);
  const close = () => { if (!busyRef.current) onClose(); };
  const dialogRef = useDialogFocus<HTMLElement>({ open: true, onClose: close, initialFocus: "h2" });
  useEffect(() => {
    mounted.current = true;
    void providerAuth.catalog(true).catch(error => {
      if (mounted.current) setError(String(error));
    }).finally(() => { if (mounted.current) setLoading(false); });
    return () => { mounted.current = false; };
  }, []);
  const hidden = new Set(catalog?.hiddenModels ?? catalog?.models.filter(model => model.hidden).map(model => `${model.provider}/${model.id}`) ?? []);
  const rows = useMemo(() => {
    const saved = new Map(catalog?.promptCacheKeys?.map(item => [JSON.stringify([item.provider, item.id]), item.mode]));
    const models = availableCatalogModels(catalog, true).map(model => {
      const cacheId = JSON.stringify([model.provider, model.id]);
      const cache = ['openai-completions', 'openai-responses'].includes(model.api)
        ? { provider: model.provider, id: model.id, mode: saved.get(cacheId) ?? 'auto' as const } : undefined;
      return { key: `${model.provider}/${model.id}`, name: model.name, available: true, cacheId, cache };
    });
    const seen = new Set(models.map(model => model.key));
    // Retired/unavailable hidden models remain manageable, never picker options.
    for (const key of catalog?.hiddenModels ?? []) if (!seen.has(key)) models.push({ key, name: key, available: false, cacheId: key, cache: undefined });
    return models;
  }, [catalog]);
  const hasCache = rows.some(row => row.cache);
  const isVisible = (key: string) => !(changes[key] ?? hidden.has(key));
  const visibleCount = rows.filter(row => row.available && isVisible(row.key)).length;
  const save = async () => {
    if (busyRef.current) return;
    busyRef.current = true; setSaving(true); setError("");
    try {
      await providerAuth.setModelVisibility(Object.entries(changes).map(([model, hidden]) => ({ model, hidden })), false, Object.values(cacheChanges));
      if (mounted.current) onClose();
    } catch (error) {
      if (mounted.current) { setError(String(error)); setSaving(false); busyRef.current = false; }
    }
  };
  const dialogMotion = largeDialogMotion(reduceMotion);
  const veilMotion = dialogVeilMotion(reduceMotion);
  return createPortal(
    <div
      className="modal-backdrop subtle-backdrop scoped-models-backdrop"
      inert={!isPresent}
      style={!isPresent ? { pointerEvents: "none" } : undefined}
      onMouseDown={event => {
        if (event.target === event.currentTarget && isPresent && !busyRef.current) onClose();
      }}
    >
      <motion.div className="modal-backdrop-tint" aria-hidden="true" {...veilMotion} />
      <motion.section
        ref={dialogRef}
        className="modal surface-modal scoped-models-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-busy={saving}
        tabIndex={-1}
        {...dialogMotion}
      >
        <header>
          <h2 id={titleId} tabIndex={-1}>{t("全局可见模型")}</h2>
          {hasCache && <button type="button" className="scoped-cache-toggle" disabled={saving}
            aria-expanded={showCache} aria-controls={listId} onClick={() => setShowCache(open => !open)}>
            <SlidersHorizontal size={14} aria-hidden="true" />{t("缓存键设置")}
          </button>}
          <button type="button" className="icon-button" disabled={saving} onClick={close} aria-label={t("关闭弹窗")}><X size={17} /></button>
        </header>
        <p className="scoped-model-hint">{hasCache && showCache
          ? t("自动沿用 Pi 设置。仅在服务商支持 prompt_cache_key 时选择「发送」。")
          : t("勾选要在所有会话和设置中显示的模型。")}</p>
        <div id={listId} className="scoped-model-list" aria-busy={loading}>
          {loading && !catalog && <Loader2 className="spin" size={16} role="status" aria-label={t("正在加载可用模型…")} />}
          {!loading && rows.length === 0 && <p>{t("暂无可用模型")}</p>}
          {rows.map(({ key, name, available, cache, cacheId }) => {
            const selected = cacheChanges[cacheId]?.mode ?? cache?.mode;
            return <div key={cacheId} className="scoped-model-row">
              <label className="scoped-model-choice">
                <input type="checkbox" disabled={saving} checked={isVisible(key)} onChange={event => {
                  const hide = !event.currentTarget.checked;
                  setChanges(previous => ({ ...previous, [key]: hide }));
                }} />
                <span><strong>{name || key}</strong><small>{key}{!available && ` · ${t("模型当前不可用")}`}</small></span>
              </label>
              {cache && showCache && <div className="scoped-cache-options" role="radiogroup" aria-label={t("{0} 的缓存键", key)}>
                {cacheOptions.map(({ mode, label }) => <label key={mode}>
                  <input type="radio" name={`${listId}-${cacheId}`} value={mode} checked={selected === mode}
                    disabled={saving || loading} onChange={() => setCacheChanges(previous => ({
                      ...previous, [cacheId]: { ...cache, mode },
                    }))} />
                  <span>{label}</span>
                </label>)}
              </div>}
              {cache && !showCache && selected !== "auto" && <span className="scoped-cache-status">
                {selected === "enabled" ? t("缓存键：发送") : t("缓存键：不发送")}
              </span>}
            </div>;
          })}
        </div>
        {error && <p role="alert">{error}</p>}
        <footer>
          {!loading && rows.length > 0 && <small>{t("已显示 {0} 个模型", visibleCount)}</small>}
          <button type="button" className="settings-cancel-btn" disabled={saving} onClick={close}>{t("取消")}</button>
          <button type="button" className="primary" disabled={saving || loading || !catalog} aria-busy={saving} onClick={() => void save()}>
            {saving ? <Loader2 className="spin" size={14} /> : <Check size={14} />}{t("保存")}
          </button>
        </footer>
      </motion.section>
    </div>,
    document.body,
  );
}

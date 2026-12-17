import { RefreshCw } from "lucide-react";

interface SettingsRefreshButtonProps {
  label: string;
  busy: boolean;
  disabled?: boolean;
  className?: string;
  onRefresh: () => void;
}

export function SettingsRefreshButton({
  label, busy, disabled, className = "icon-button", onRefresh,
}: SettingsRefreshButtonProps) {
  return (
    <button type="button" className={className} aria-label={label} title={label}
      aria-busy={busy} disabled={busy || disabled} onClick={onRefresh}>
      <RefreshCw size={14} aria-hidden="true" className={busy ? "update-settings-spin" : undefined} />
    </button>
  );
}

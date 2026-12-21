import type { HostSettings } from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export function coordinatorCanApprove(settings: HostSettings): boolean {
  return settings.orchestration?.coordinator_can_approve !== false;
}

export function withCoordinatorCanApprove(
  settings: HostSettings,
  value: boolean,
): HostSettings {
  return {
    ...settings,
    orchestration: {
      ...settings.orchestration,
      coordinator_can_approve: value,
    },
  };
}

export function CoordinatorApproveToggle({
  checked,
  saving,
  error,
  message,
  onChange,
}: {
  checked: boolean;
  saving: boolean;
  error?: string;
  message?: string;
  onChange: (next: boolean) => void;
}) {
  const strings = vi.attention.toggle;
  return (
    <div className="attention-toggle">
      <label>
        <input
          type="checkbox"
          checked={checked}
          disabled={saving}
          onChange={(event) => onChange(event.target.checked)}
        />
        <span>{strings.label}</span>
      </label>
      <p className="muted attention-hint">{strings.hint}</p>
      {error ? (
        <p role="alert" className="error-text">
          {error}
        </p>
      ) : null}
      {message ? (
        <p role="status" className="muted">
          {message}
        </p>
      ) : null}
    </div>
  );
}

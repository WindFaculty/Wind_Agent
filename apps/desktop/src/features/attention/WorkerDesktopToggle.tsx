import { useState } from "react";

import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useSettingsStore } from "../../state/settingsStore";

/** Cờ `orchestration.worker_desktop` (FW6), mặc định tắt. */
export function WorkerDesktopToggle({ host }: { host: HostClient }) {
  const checked = useSettingsStore((state) => state.settings.orchestration?.worker_desktop === true);
  const saving = useSettingsStore((state) => state.saving);
  const [failed, setFailed] = useState(false);
  const strings = vi.attention.desktopToggle;

  async function toggle(next: boolean) {
    setFailed(false);
    try {
      await useSettingsStore.getState().updateFresh(host, (current) => ({
        ...current,
        orchestration: { ...current.orchestration, worker_desktop: next },
      }));
    } catch {
      setFailed(true);
    }
  }

  return (
    <div className="attention-toggle">
      <label>
        <input
          type="checkbox"
          checked={checked}
          disabled={saving}
          onChange={(event) => void toggle(event.target.checked)}
        />
        <span>{strings.label}</span>
      </label>
      <p className="muted attention-hint">{strings.hint}</p>
      {failed ? (
        <p role="alert" className="error-text">
          {strings.saveFailed}
        </p>
      ) : null}
    </div>
  );
}

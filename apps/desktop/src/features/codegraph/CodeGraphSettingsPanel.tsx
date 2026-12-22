import { useState } from "react";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";

export function CodeGraphSettingsView({ enabled, saving, failed, onToggle }: {
  enabled: boolean;
  saving: boolean;
  failed: boolean;
  onToggle(enabled: boolean): void;
}) {
  const t = vi.codegraph;
  return (
    <section className="panel" data-testid="codegraph-settings">
      <h2>{t.settingTitle}</h2>
      <label className="ext-checkbox-row">
        <input type="checkbox" checked={enabled} disabled={saving} onChange={(event) => onToggle(event.currentTarget.checked)} />
        <span>{t.settingLabel}</span>
      </label>
      <p className="muted">{t.settingHint}</p>
      {failed ? <p className="field-error" role="alert">{vi.settings.saveFailed}</p> : null}
    </section>
  );
}

export function CodeGraphSettingsPanel() {
  const enabled = useSettingsStore((state) => state.settings.code_graph?.agent_tool ?? false);
  const save = useSettingsStore((state) => state.save);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);

  async function toggle(agent_tool: boolean) {
    setSaving(true);
    setFailed(false);
    try {
      await save(activeHost(), (current) => ({ ...current, code_graph: { agent_tool } }));
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  }

  return <CodeGraphSettingsView enabled={enabled} saving={saving} failed={failed} onToggle={(next) => void toggle(next)} />;
}

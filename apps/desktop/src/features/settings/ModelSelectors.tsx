import type { ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useEnabledModels, useDisabledKeys } from "../../state/catalogStore";
import { useSettingsStore } from "../../state/settingsStore";

export function modelKey(model: ModelRef): string {
  return `${model.provider_id}|${model.model_id}`;
}

export function parseModelKey(value: string): ModelRef | null {
  const [providerId, ...rest] = value.split("|");
  const modelId = rest.join("|");
  if (!providerId || !modelId) return null;
  return { provider_id: providerId, model_id: modelId };
}

export function ModelSelectors() {
  const models = useEnabledModels();
  const disabled = useDisabledKeys();
  const settings = useSettingsStore((state) => state.settings);
  const save = useSettingsStore((state) => state.save);

  const defaultValue = settings.default_model && !disabled.has(modelKey(settings.default_model))
    ? modelKey(settings.default_model)
    : models[0]
      ? modelKey(models[0])
      : "";

  function update(patch: { default_model?: ModelRef; summary_model?: ModelRef | undefined }) {
    try {
      void save(activeHost(), (current) => ({ ...current, ...patch }));
    } catch {
      // Runtime host is not ready; the next settings screen mount reloads.
    }
  }

  return (
    <div className="model-selectors">
      <label>
        <span>{vi.settings.defaultModel}</span>
        <select
          value={defaultValue}
          onChange={(event) => {
            const model = parseModelKey(event.target.value);
            if (model) update({ default_model: model });
          }}
          disabled={models.length === 0}
        >
          {models.length === 0 ? <option value="">{vi.chat.noModel}</option> : null}
          {models.map((model) => (
            <option key={modelKey(model)} value={modelKey(model)}>
              {model.display_name}
            </option>
          ))}
        </select>
      </label>
      <label>
        <span>{vi.settings.summaryModel}</span>
        <select
          value={settings.summary_model ? modelKey(settings.summary_model) : ""}
          onChange={(event) => {
            if (event.target.value === "") {
              update({ summary_model: undefined });
              return;
            }
            const model = parseModelKey(event.target.value);
            if (model) update({ summary_model: model });
          }}
          disabled={models.length === 0}
        >
          <option value="">{vi.settings.summaryModelCurrent}</option>
          {settings.summary_model && disabled.has(modelKey(settings.summary_model)) && (
            <option disabled value={modelKey(settings.summary_model)}>
              {settings.summary_model.model_id} · {vi.models.disabled}
            </option>
          )}
          {models.map((model) => (
            <option key={modelKey(model)} value={modelKey(model)}>
              {model.display_name}
            </option>
          ))}
        </select>
      </label>
    </div>
  );
}

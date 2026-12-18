import type { ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useEnabledModels, useDisabledKeys } from "../../state/catalogStore";
import { useSettingsStore } from "../../state/settingsStore";
import { Select } from "../../ui/Select";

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
        <Select
          value={defaultValue}
          disabled={models.length === 0}
          options={
            models.length === 0
              ? [{ value: "", label: vi.chat.noModel }]
              : models.map((model) => ({
                  value: modelKey(model),
                  label: model.display_name,
                  description: model.provider_id,
                }))
          }
          onChange={(next) => {
            const model = parseModelKey(next);
            if (model) update({ default_model: model });
          }}
        />
      </label>
      <label>
        <span>{vi.settings.summaryModel}</span>
        <Select
          value={settings.summary_model ? modelKey(settings.summary_model) : ""}
          disabled={models.length === 0}
          options={[
            { value: "", label: vi.settings.summaryModelCurrent },
            ...(settings.summary_model && disabled.has(modelKey(settings.summary_model))
              ? [
                  {
                    value: modelKey(settings.summary_model),
                    label: `${settings.summary_model.model_id} · ${vi.models.disabled}`,
                    disabled: true,
                  },
                ]
              : []),
            ...models.map((model) => ({
              value: modelKey(model),
              label: model.display_name,
              description: model.provider_id,
            })),
          ]}
          onChange={(next) => {
            if (next === "") {
              update({ summary_model: undefined });
              return;
            }
            const model = parseModelKey(next);
            if (model) update({ summary_model: model });
          }}
        />
      </label>
    </div>
  );
}

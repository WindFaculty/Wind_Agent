import type { ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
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
  const models = useCatalogStore((state) => state.models);
  const defaultModel = useSettingsStore((state) => state.defaultModel);
  const summaryModel = useSettingsStore((state) => state.summaryModel);
  const update = useSettingsStore((state) => state.update);

  const defaultValue = defaultModel
    ? modelKey(defaultModel)
    : models[0]
      ? modelKey(models[0])
      : "";

  return (
    <div className="model-selectors">
      <label>
        <span>{vi.settings.defaultModel}</span>
        <select
          value={defaultValue}
          onChange={(event) => update({ defaultModel: parseModelKey(event.target.value) })}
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
          value={summaryModel ? modelKey(summaryModel) : ""}
          onChange={(event) =>
            update({
              summaryModel:
                event.target.value === "" ? null : parseModelKey(event.target.value),
            })
          }
          disabled={models.length === 0}
        >
          <option value="">{vi.settings.summaryModelCurrent}</option>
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

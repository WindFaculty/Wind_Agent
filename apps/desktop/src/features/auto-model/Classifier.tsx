import { useModelName, type Catalog } from "@/entities/catalog";
import type { DecisionBackend, DecisionBackendRef } from "@/shared/api";
import type { Change } from "./AutoModelPanel";
import css from "./AutoModel.module.css";

const BACKENDS: readonly string[] = ["ollama", "openrouter", "gemini"] satisfies DecisionBackend[];
const BUILT_IN = "";
const keyOf = ({ backend, model }: DecisionBackendRef) => `${backend}/${model}`;

/** Which model rates how hard a request is. Only some providers can do that. */
export function Classifier({ catalog, change }: { catalog: Catalog; change: Change }) {
  const nameOf = useModelName();
  const { classifier } = catalog.auto;
  const choices = catalog.models
    .filter((model) => BACKENDS.includes(model.provider_id) && model.tier !== "voice")
    .map((model): DecisionBackendRef => ({ backend: model.provider_id as DecisionBackend, model: model.model_id }));
  if (classifier && !choices.some((choice) => keyOf(choice) === keyOf(classifier))) choices.push(classifier);
  return (
    <label className={css.row}>
      <span className={css.muted}>Model đánh giá độ khó</span>
      <select
        value={classifier ? keyOf(classifier) : BUILT_IN}
        onChange={(event) => {
          const picked = choices.find((choice) => keyOf(choice) === event.target.value);
          change(({ classifier: _old, ...auto }) => ({ ...auto, ...(picked && { classifier: picked }) }));
        }}
      >
        <option value={BUILT_IN}>Bộ đánh giá nhanh có sẵn</option>
        {choices.map((choice) => (
          <option key={keyOf(choice)} value={keyOf(choice)}>
            {nameOf({ provider_id: choice.backend, model_id: choice.model })}
          </option>
        ))}
      </select>
    </label>
  );
}

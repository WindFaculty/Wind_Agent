import { useEffect, useState } from "react";
import type { ModelRef, ModelTier } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import {
  DEFAULT_ROUTING,
  addModel,
  autoModelForm,
  classifierOptions,
  modelLabel,
  modelRefKey,
  moveModel,
  parseModelRefKey,
  removeModel,
  serializeAutoModel,
  serializeRouting,
  validateAutoModelForm,
  type AutoModelForm,
} from "./autoModel";

const TIERS: ModelTier[] = ["light", "standard", "strong"];

function ModelListEditor({
  label,
  list,
  testId,
  onChange,
}: {
  label: string;
  list: ModelRef[];
  testId: string;
  onChange: (next: ModelRef[]) => void;
}) {
  const models = useCatalogStore((state) => state.models);
  return (
    <div className="auto-list" data-testid={testId}>
      <h3>{label}</h3>
      {list.length === 0 ? (
        <p className="muted">{vi.models.auto.emptyTier}</p>
      ) : (
        <ol className="auto-model-list">
          {list.map((ref, index) => (
            <li key={modelRefKey(ref)} data-testid={`${testId}-item`}>
              <code>{modelLabel(ref, models)}</code>
              <span className="auto-list-actions">
                <button
                  type="button"
                  className="ghost icon-button"
                  data-testid={`${testId}-up`}
                  aria-label={vi.models.auto.moveUp}
                  title={vi.models.auto.moveUp}
                  disabled={index === 0}
                  onClick={() => onChange(moveModel(list, index, -1))}
                >
                  ↑
                </button>
                <button
                  type="button"
                  className="ghost icon-button"
                  data-testid={`${testId}-down`}
                  aria-label={vi.models.auto.moveDown}
                  title={vi.models.auto.moveDown}
                  disabled={index === list.length - 1}
                  onClick={() => onChange(moveModel(list, index, 1))}
                >
                  ↓
                </button>
                <button
                  type="button"
                  className="ghost icon-button danger"
                  data-testid={`${testId}-remove`}
                  aria-label={vi.models.auto.remove}
                  title={vi.models.auto.remove}
                  onClick={() => onChange(removeModel(list, index))}
                >
                  ×
                </button>
              </span>
            </li>
          ))}
        </ol>
      )}
      <select
        value=""
        data-testid={`${testId}-add`}
        aria-label={vi.models.auto.addModel}
        onChange={(event) => {
          const ref = parseModelRefKey(event.target.value);
          if (ref) onChange(addModel(list, ref));
        }}
      >
        <option value="">{vi.models.auto.addModel}</option>
        {models.map((model) => {
          const ref = { provider_id: model.provider_id, model_id: model.model_id };
          return (
            <option key={modelRefKey(ref)} value={modelRefKey(ref)}>
              {modelLabel(ref, models)}
            </option>
          );
        })}
      </select>
    </div>
  );
}

export function AutoModelPanel() {
  const settings = useSettingsStore((state) => state.settings);
  const save = useSettingsStore((state) => state.save);
  const saving = useSettingsStore((state) => state.saving);
  const models = useCatalogStore((state) => state.models);
  const [form, setForm] = useState<AutoModelForm>(() => autoModelForm(settings));
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    setForm(autoModelForm(settings));
  }, [settings]);

  function patch(next: Partial<AutoModelForm>): void {
    setForm((current) => ({ ...current, ...next }));
    setSaved(false);
  }

  function setTier(tier: ModelTier, list: ModelRef[]): void {
    setForm((current) => ({ ...current, tiers: { ...current.tiers, [tier]: list } }));
    setSaved(false);
  }

  async function submit() {
    const validation = validateAutoModelForm(form);
    if (validation !== null) {
      setError(vi.models.auto.deadlineInvalid);
      return;
    }
    setError(null);
    try {
      await save(activeHost(), (current) => ({
        ...current,
        auto_model: serializeAutoModel(form),
        routing: serializeRouting(form, current.routing),
      }));
      if (useSettingsStore.getState().error === undefined) {
        setSaved(true);
      } else {
        setError(vi.models.auto.saveFailed);
      }
    } catch {
      setError(vi.models.auto.saveFailed);
    }
  }

  const breaker = settings.routing?.breaker ?? DEFAULT_ROUTING.breaker;

  return (
    <section className="panel auto-panel" data-testid="auto-model-section">
      <h2>{vi.models.auto.title}</h2>
      <p className="muted">{vi.models.auto.hint}</p>
      <div className="auto-fields">
        <label>
          <span>{vi.models.auto.classifier}</span>
          <select
            value={form.classifier}
            data-testid="auto-classifier"
            onChange={(event) => patch({ classifier: event.target.value })}
          >
            <option value="">{vi.models.auto.classifierNone}</option>
            {form.classifier.length > 0 &&
            !classifierOptions(models).some((group) =>
              group.entries.some((entry) => entry.value === form.classifier),
            ) ? (
              <option value={form.classifier}>{form.classifier}</option>
            ) : null}
            {classifierOptions(models).map((group) => (
              <optgroup key={group.backend} label={group.label}>
                {group.entries.map((entry) => (
                  <option key={entry.value} value={entry.value}>
                    {entry.label}
                  </option>
                ))}
              </optgroup>
            ))}
          </select>
        </label>
        <label>
          <span>{vi.models.auto.deadline}</span>
          <input
            type="number"
            min={50}
            max={5000}
            value={form.deadline}
            data-testid="auto-deadline"
            aria-invalid={error === vi.models.auto.deadlineInvalid}
            onChange={(event) => patch({ deadline: event.target.value })}
          />
        </label>
        <label className="auto-toggle">
          <span>{vi.models.auto.freeFirst}</span>
          <input
            type="checkbox"
            checked={form.freeFirst}
            data-testid="auto-free-first"
            onChange={(event) => patch({ freeFirst: event.target.checked })}
          />
        </label>
      </div>
      <div className="auto-lists">
        {TIERS.map((tier) => (
          <ModelListEditor
            key={tier}
            label={vi.models.auto.tiers[tier]}
            list={form.tiers[tier]}
            testId={`auto-tier-${tier}`}
            onChange={(next) => setTier(tier, next)}
          />
        ))}
      </div>
      <ModelListEditor
        label={vi.models.auto.fallback}
        list={form.fallbackChain}
        testId="auto-fallback"
        onChange={(next) => patch({ fallbackChain: next })}
      />
      <div className="auto-breaker">
        <h3>{vi.models.auto.breaker}</h3>
        <p className="muted">
          {vi.models.auto.breakerValues(
            Number(breaker.failures),
            Number(breaker.window_s),
            Number(breaker.cooldown_s),
          )}
        </p>
      </div>
      {error ? (
        <p className="error-text" data-testid="auto-error">
          {error}
        </p>
      ) : null}
      <div className="settings-save-row">
        <button
          type="button"
          className="primary"
          data-testid="auto-save"
          disabled={saving}
          onClick={() => void submit()}
        >
          {saving ? vi.models.saving : vi.models.auto.save}
        </button>
        {saved ? <p className="muted">{vi.models.auto.saved}</p> : null}
      </div>
    </section>
  );
}

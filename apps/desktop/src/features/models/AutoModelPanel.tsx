import {
  ArrowDown, ArrowUp, BrainCircuit, Check, ChevronDown, Clock3, Layers, ListFilter,
  ListRestart, Plus, Save, ShieldCheck, X, Zap,
} from "lucide-react";
import { useMemo, useState } from "react";
import type { ModelRef, ModelTier } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useDisabledKeys, useEnabledModels } from "../../state/catalogStore";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import {
  AUTO_DEADLINE_MAX_MS,
  AUTO_DEADLINE_MIN_MS,
  DEFAULT_ROUTING,
  addModel,
  autoModelForm,
  classifierChoices,
  modelChoices,
  modelRefKey,
  moveModel,
  parseModelRefKey,
  removeModel,
  serializeAutoModel,
  serializeRouting,
  validateAutoModelForm,
  type AutoModelForm,
  type GatewayPolicyForm,
} from "./autoModel";
import { ModelChooser } from "./ModelChooser";
import { ProviderLogo } from "./ProviderLogo";

const TIERS: ModelTier[] = ["light", "standard", "strong"];
const ICONS = { light: Zap, standard: Layers, strong: BrainCircuit, fallback: ListRestart };

function ModelListEditor({ tier, list, onChange }: {
  tier: ModelTier | "fallback";
  list: ModelRef[];
  onChange: (next: ModelRef[]) => void;
}) {
  const models = useEnabledModels();
  const disabled = useDisabledKeys();
  const [choosing, setChoosing] = useState(false);
  const Icon = ICONS[tier];
  const fallback = tier === "fallback";
  const label = fallback ? vi.models.auto.fallback : vi.models.auto.tiers[tier];
  const hint = fallback ? vi.models.auto.fallbackHint : vi.models.auto.tierHints[tier];
  const testId = fallback ? "auto-fallback" : `auto-tier-${tier}`;
  const title = `${vi.models.auto.addModel} · ${label}`;

  return (
    <section className="auto-list" data-tier={tier} data-testid={testId} aria-label={label}>
      <div className="auto-list-heading">
        <span className="tier-icon"><Icon size={18} aria-hidden="true" /></span>
        <div>
          <h3>{label}</h3>
          <p>{hint}</p>
        </div>
        <button
          type="button" className="model-add" aria-haspopup="dialog" title={title}
          aria-label={title} data-testid={`${testId}-add`} onClick={() => setChoosing(true)}
        >
          <Plus size={15} aria-hidden="true" /><span>{vi.models.auto.addModel}</span>
        </button>
      </div>
      {list.length > 0 && (
        <ol className="auto-model-list" aria-label={vi.models.auto.priority}>
          {list.map((ref, index) => {
            const key = modelRefKey(ref);
            const name = models.find((model) => modelRefKey(model) === key)?.display_name ?? ref.model_id;
            return (
              <li key={key} data-testid={`${testId}-item`}>
                <span className="model-rank">{index + 1}</span>
                <ProviderLogo id={ref.provider_id} />
                <span className="model-selection" title={`${ref.provider_id}/${ref.model_id}`}>
                  <strong>{name}</strong> <small>{ref.provider_id}</small>
                  {disabled.has(key) && <small>{vi.models.disabled}</small>}
                </span>
                <span className="auto-list-actions">
                  <button
                    type="button" className="ghost icon-button" data-testid={`${testId}-up`}
                    aria-label={`${vi.models.auto.moveUp} · ${name}`} title={vi.models.auto.moveUp}
                    disabled={index === 0} onClick={() => onChange(moveModel(list, index, -1))}
                  >
                    <ArrowUp size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button" className="ghost icon-button" data-testid={`${testId}-down`}
                    aria-label={`${vi.models.auto.moveDown} · ${name}`} title={vi.models.auto.moveDown}
                    disabled={index === list.length - 1} onClick={() => onChange(moveModel(list, index, 1))}
                  >
                    <ArrowDown size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button" className="ghost icon-button danger" data-testid={`${testId}-remove`}
                    aria-label={`${vi.models.auto.remove} · ${name}`} title={vi.models.auto.remove}
                    onClick={() => onChange(removeModel(list, index))}
                  >
                    <X size={14} aria-hidden="true" />
                  </button>
                </span>
              </li>
            );
          })}
        </ol>
      )}
      {choosing && (
        <ModelChooser
          title={title}
          choices={modelChoices(models, list)}
          empty={models.length ? vi.models.auto.allAdded : vi.models.auto.noCatalog}
          onPick={(value) => {
            const ref = parseModelRefKey(value);
            if (ref) onChange(addModel(list, ref));
          }}
          onClose={() => setChoosing(false)}
        />
      )}
    </section>
  );
}

function ClassifierField({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const models = useEnabledModels();
  const disabled = useDisabledKeys();
  const [choosing, setChoosing] = useState(false);
  const choices = useMemo(() => classifierChoices(models).filter(c => !disabled.has(c.value)), [models, disabled]);
  const selected = choices.find((choice) => choice.value === value);
  const ref = parseModelRefKey(value);
  const label = selected?.label ?? ref?.model_id ?? value;
  return (
    <div className="classifier-field">
      <span title={vi.models.auto.classifierHint}>{vi.models.auto.classifier}</span>
      <button
        type="button" data-testid="auto-classifier" aria-haspopup="dialog"
        aria-label={`${vi.models.auto.classifier} · ${label}`} title={value.replace("|", " / ") || label}
        onClick={() => setChoosing(true)}
      >
        {ref ? <ProviderLogo id={ref.provider_id} /> : <ListFilter size={16} aria-hidden="true" />}
        <span>{label}{disabled.has(value) && ` · ${vi.models.disabled}`}</span>
        <ChevronDown size={15} aria-hidden="true" />
      </button>
      {choosing && (
        <ModelChooser title={vi.models.auto.classifier} choices={choices} current={value}
          onPick={onChange} onClose={() => setChoosing(false)} />
      )}
    </div>
  );
}

export function AutoModelPanel() {
  const settings = useSettingsStore((state) => state.settings);
  const save = useSettingsStore((state) => state.save);
  const saving = useSettingsStore((state) => state.saving);
  // Layout autosaves replace the whole settings object, even while editing a tier.
  const [draft, setDraft] = useState<AutoModelForm | null>(null);
  const form = draft ?? autoModelForm(settings);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  function patch(next: Partial<AutoModelForm>): void {
    setError(null);
    setDraft({ ...form, ...next });
    setSaved(false);
  }

  function setTier(tier: ModelTier, list: ModelRef[]): void {
    patch({ tiers: { ...form.tiers, [tier]: list } });
  }

  function patchPolicy(next: Partial<GatewayPolicyForm>): void {
    patch({ policy: { ...form.policy, ...next }, policyEdited: true });
  }

  async function submit() {
    const validation = validateAutoModelForm(form);
    if (validation !== null) {
      setError(
        validation === "policyInvalid"
          ? vi.models.auto.policy.invalid
          : vi.models.auto.deadlineInvalid,
      );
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
        setDraft((current) => current === draft ? null : current);
        setSaved(true);
      } else {
        setError(vi.models.auto.saveFailed);
      }
    } catch {
      setError(vi.models.auto.saveFailed);
    }
  }

  const breaker = settings.routing?.breaker ?? DEFAULT_ROUTING.breaker;
  const hasTiers = TIERS.some((tier) => form.tiers[tier].length > 0);

  return (
    <section className="panel auto-panel" data-testid="auto-model-section">
      <header className="auto-heading">
        <div>
          <h2>{vi.models.auto.title}</h2>
          <p>{vi.models.auto.hint}</p>
        </div>
        <svg className="auto-routes" viewBox="0 0 154 76" fill="none" aria-hidden="true">
          <g stroke="currentColor" strokeWidth="1.5">
            <path d="M0 38h58c27 0 15-26 43-26h35M0 38h136M58 38c27 0 15 26 43 26h35" />
            <circle cx="46" cy="38" r="14" fill="var(--panel)" />
            <path d="M40 38h12m-6-6v12m-4-10 8 8m0-8-8 8" strokeLinecap="round" />
          </g>
          {TIERS.map((tier, i) => (
            <g key={tier} data-tier={tier} transform={`translate(136 ${12 + i * 26})`}>
              <circle r="9" fill="var(--tier)" opacity=".16" />
              <circle r="4" fill="var(--tier)" />
            </g>
          ))}
        </svg>
      </header>
      <div className="auto-fields">
        <ClassifierField value={form.classifier} onChange={(classifier) => patch({ classifier })} />
        <label className="deadline-field">
          <span>{vi.models.auto.deadline}</span>
          <span className="deadline-input">
            <Clock3 size={15} aria-hidden="true" />
            <input
              type="number" min={AUTO_DEADLINE_MIN_MS} max={AUTO_DEADLINE_MAX_MS}
              value={form.deadline} data-testid="auto-deadline"
              aria-invalid={error === vi.models.auto.deadlineInvalid}
              onChange={(event) => patch({ deadline: event.target.value })}
            />
            ms
          </span>
        </label>
        <label className="auto-toggle">
          {vi.models.auto.freeFirst}
          <input
            type="checkbox" role="switch" checked={form.freeFirst} data-testid="auto-free-first"
            onChange={(event) => patch({ freeFirst: event.target.checked })}
          />
        </label>
      </div>
      <div className="tier-intro">
        <h3>{vi.models.auto.tierTitle}</h3>
        <p>{hasTiers ? vi.models.auto.customTiers : vi.models.auto.defaultTiers}</p>
      </div>
      <div className="auto-lists">
        {TIERS.map((tier) => (
          <ModelListEditor
            key={tier} tier={tier}
            list={form.tiers[tier]}
            onChange={(next) => setTier(tier, next)}
          />
        ))}
        <ModelListEditor
          tier="fallback" list={form.fallbackChain}
          onChange={(next) => patch({ fallbackChain: next })}
        />
      </div>
      <details className="gateway-policy-section" data-testid="gateway-policy-section">
        <summary>{vi.models.auto.policy.title}</summary>
        <p className="muted">{vi.models.auto.policy.hint}</p>
        <div className="auto-fields gateway-policy-grid">
          <label className="deadline-field">
            <span>{vi.models.auto.policy.authCooldown}</span>
            <input
              type="number" min={1}
              value={form.policy.authQuarantineCooldownS}
              data-testid="policy-auth-cooldown"
              onChange={(event) => patchPolicy({ authQuarantineCooldownS: event.target.value })}
            />
          </label>
          <label className="deadline-field">
            <span>{vi.models.auto.policy.quotaCooldown}</span>
            <input
              type="number" min={1}
              value={form.policy.quotaQuarantineCooldownS}
              data-testid="policy-quota-cooldown"
              onChange={(event) => patchPolicy({ quotaQuarantineCooldownS: event.target.value })}
            />
          </label>
          <label className="deadline-field">
            <span>{vi.models.auto.policy.maxDerived}</span>
            <input
              type="number" min={1}
              value={form.policy.maxDerivedCandidates}
              data-testid="policy-max-derived"
              onChange={(event) => patchPolicy({ maxDerivedCandidates: event.target.value })}
            />
          </label>
          <label className="deadline-field">
            <span>{vi.models.auto.policy.allBlockedWait}</span>
            <input
              type="number" min={0}
              value={form.policy.allBlockedWaitMs}
              data-testid="policy-all-blocked-wait"
              onChange={(event) => patchPolicy({ allBlockedWaitMs: event.target.value })}
            />
          </label>
          <label className="deadline-field">
            <span>{vi.models.auto.policy.pacingInterval}</span>
            <input
              type="number" min={0}
              value={form.policy.pacingIntervalMs}
              data-testid="policy-pacing-interval"
              onChange={(event) => patchPolicy({ pacingIntervalMs: event.target.value })}
            />
          </label>
          <label className="deadline-field">
            <span>{vi.models.auto.policy.maxInflight}</span>
            <input
              type="number" min={0}
              value={form.policy.maxInflightPerProvider}
              data-testid="policy-max-inflight"
              onChange={(event) => patchPolicy({ maxInflightPerProvider: event.target.value })}
            />
          </label>
          <label className="auto-toggle">
            {vi.models.auto.policy.adaptivePacing}
            <input
              type="checkbox" role="switch"
              checked={form.policy.adaptivePacing}
              data-testid="policy-adaptive-pacing"
              onChange={(event) => patchPolicy({ adaptivePacing: event.target.checked })}
            />
          </label>
          <label className="auto-toggle">
            {vi.models.auto.policy.qualityGuard}
            <input
              type="checkbox" role="switch"
              checked={form.policy.qualityGuard}
              data-testid="policy-quality-guard"
              onChange={(event) => patchPolicy({ qualityGuard: event.target.checked })}
            />
          </label>
        </div>
      </details>
      {error && <p className="error-text" role="alert" data-testid="auto-error">{error}</p>}
      <footer className="auto-footer">
        <div className="auto-breaker">
          <ShieldCheck size={17} aria-hidden="true" />
          {vi.models.auto.breakerValues(
            Number(breaker.failures),
            Number(breaker.window_s),
            Number(breaker.cooldown_s),
          )}
        </div>
        <div className="auto-save-actions">
          {saved && !draft && <span role="status">{vi.models.auto.saved}</span>}
          {draft && (
            <button type="button" className="ghost" data-testid="auto-discard" disabled={saving}
              onClick={() => {
                setDraft(null);
                setError(null);
                setSaved(false);
              }}>
              {vi.models.cancel}
            </button>
          )}
          <button
            type="button" className="primary" data-testid="auto-save" disabled={saving}
            onClick={() => void submit()}
          >
            {saved && !draft ? <Check size={15} aria-hidden="true" /> : <Save size={15} aria-hidden="true" />}
            {saving ? vi.models.saving : vi.models.auto.save}
          </button>
        </div>
      </footer>
    </section>
  );
}

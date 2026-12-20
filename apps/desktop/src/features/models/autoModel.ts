import type {
  AutoModelSettings,
  DecisionBackend,
  DecisionBackendRef,
  HostSettings,
  ModelCatalogEntry,
  ModelRef,
  ModelTier,
  RoutingSettings,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { CODEX_ID } from "./providers";

export const DEFAULT_AUTO_DEADLINE_MS = 400;
export const AUTO_DEADLINE_MIN_MS = 50;
export const AUTO_DEADLINE_MAX_MS = 5000;

/** Gateway defaults for decision backends. */
export const OPENROUTER_DECISION_DEFAULT = "perplexity/pplx-decider-v1.3:free";
export const GEMINI_DECISION_DEFAULT = "gemini-decision-1";
export const GEMINI_DECISION_MODELS = [GEMINI_DECISION_DEFAULT, "gemini-decision-2"] as const;

export const DEFAULT_ROUTING: RoutingSettings = {
  free_first: true,
  fallback_chain: [],
  breaker: { failures: 5, window_s: 60, cooldown_s: 60 },
};

export const EMPTY_TIERS: Record<ModelTier, ModelRef[]> = {
  light: [],
  standard: [],
  strong: [],
};

export interface AutoModelForm {
  classifier: string;
  deadline: string;
  tiers: Record<ModelTier, ModelRef[]>;
  freeFirst: boolean;
  fallbackChain: ModelRef[];
}

export type AutoModelFormError = "deadlineInvalid";

export function modelRefKey(ref: ModelRef): string {
  return `${ref.provider_id}|${ref.model_id}`;
}

export function parseModelRefKey(value: string): ModelRef | null {
  const separator = value.indexOf("|");
  if (separator <= 0) return null;
  const providerId = value.slice(0, separator);
  const modelId = value.slice(separator + 1);
  return providerId.length > 0 && modelId.length > 0
    ? { provider_id: providerId, model_id: modelId }
    : null;
}

function cloneTiers(tiers: Record<ModelTier, ModelRef[]>): Record<ModelTier, ModelRef[]> {
  return {
    light: [...tiers.light],
    standard: [...tiers.standard],
    strong: [...tiers.strong],
  };
}

export function classifierValue(ref: DecisionBackendRef | undefined): string {
  return ref === undefined ? "" : `${ref.backend}|${ref.model}`;
}

export function parseClassifierValue(value: string): DecisionBackendRef | undefined {
  if (value.length === 0) return undefined;
  const separator = value.indexOf("|");
  if (separator <= 0) return undefined;
  const backend = value.slice(0, separator);
  if (backend !== "ollama" && backend !== "openrouter" && backend !== "gemini") {
    return undefined;
  }
  const model = value.slice(separator + 1);
  return model.length > 0 ? { backend: backend as DecisionBackend, model } : undefined;
}

export interface ClassifierGroup {
  backend: DecisionBackend;
  label: string;
  entries: { value: string; label: string }[];
}

/** None is rendered separately; each backend lists the models the gateway can call. */
export function classifierOptions(
  models: readonly ModelCatalogEntry[],
): ClassifierGroup[] {
  const ollama = new Map<string, string>();
  for (const model of models) {
    if (model.local === true || model.provider_id === "ollama") {
      ollama.set(model.model_id, model.display_name);
    }
  }
  const openrouter = new Map<string, string>();
  for (const model of models) {
    if (model.provider_id === "openrouter") openrouter.set(model.model_id, model.display_name);
  }
  openrouter.set(OPENROUTER_DECISION_DEFAULT, OPENROUTER_DECISION_DEFAULT);
  const gemini = new Map<string, string>();
  for (const model of models) {
    if (model.protocol === "gemini_decisions") {
      gemini.set(model.model_id, model.display_name);
    }
  }
  for (const id of GEMINI_DECISION_MODELS) {
    if (!gemini.has(id)) gemini.set(id, id);
  }
  for (const model of models) {
    if (model.provider_id === "gemini" && !gemini.has(model.model_id)) {
      gemini.set(model.model_id, model.display_name);
    }
  }
  const group = (
    backend: DecisionBackend,
    entries: Map<string, string>,
    label: string,
  ): ClassifierGroup => ({
    backend,
    label,
    entries: [...entries.entries()].map(([model, modelLabel]) => ({
      value: `${backend}|${model}`,
      label: modelLabel,
    })),
  });
  return [
    group("ollama", ollama, vi.models.auto.backends.ollama),
    group("openrouter", openrouter, vi.models.auto.backends.openrouter),
    group("gemini", gemini, vi.models.auto.backends.gemini),
  ];
}

export function autoModelForm(settings: HostSettings): AutoModelForm {
  return {
    classifier: classifierValue(settings.auto_model?.classifier),
    deadline: String(settings.auto_model?.deadline_ms ?? DEFAULT_AUTO_DEADLINE_MS),
    tiers: cloneTiers(settings.auto_model?.tiers ?? EMPTY_TIERS),
    freeFirst: settings.routing?.free_first ?? DEFAULT_ROUTING.free_first,
    fallbackChain: [...(settings.routing?.fallback_chain ?? [])],
  };
}

export function validateAutoModelForm(form: AutoModelForm): AutoModelFormError | null {
  const value = Number(form.deadline);
  if (
    form.deadline.trim().length === 0 ||
    !Number.isInteger(value) ||
    value < AUTO_DEADLINE_MIN_MS ||
    value > AUTO_DEADLINE_MAX_MS
  ) {
    return "deadlineInvalid";
  }
  return null;
}

export function serializeAutoModel(form: AutoModelForm): AutoModelSettings {
  const classifier = parseClassifierValue(form.classifier);
  return {
    ...(classifier === undefined ? {} : { classifier }),
    deadline_ms: Number(form.deadline),
    tiers: cloneTiers(form.tiers),
  };
}

export function serializeRouting(
  form: AutoModelForm,
  current: RoutingSettings | undefined,
): RoutingSettings {
  return {
    free_first: form.freeFirst,
    fallback_chain: [...form.fallbackChain],
    breaker: current?.breaker ?? DEFAULT_ROUTING.breaker,
    ...(current?.policy === undefined ? {} : { policy: current.policy }),
  };
}

export function addModel(list: readonly ModelRef[], ref: ModelRef): ModelRef[] {
  const key = modelRefKey(ref);
  if (list.some((entry) => modelRefKey(entry) === key)) return [...list];
  return [...list, ref];
}

export function removeModel(list: readonly ModelRef[], index: number): ModelRef[] {
  return list.filter((_, entryIndex) => entryIndex !== index);
}

export function moveModel(list: readonly ModelRef[], index: number, delta: -1 | 1): ModelRef[] {
  const target = index + delta;
  if (target < 0 || target >= list.length) return [...list];
  const next = [...list];
  const [entry] = next.splice(index, 1);
  if (entry === undefined) return next;
  next.splice(target, 0, entry);
  return next;
}

export interface ModelChoice {
  value: string;
  label: string;
  provider: string;
  local?: boolean;
  free?: boolean;
}

export function modelChoices(
  models: readonly ModelCatalogEntry[],
  list: readonly ModelRef[],
): ModelChoice[] {
  const added = new Set(list.map(modelRefKey));
  return models
    .filter((model) => model.provider_id !== CODEX_ID && model.protocol !== "gemini_decisions" && !added.has(modelRefKey(model)))
    .map((model) => ({
      value: modelRefKey(model),
      label: model.display_name,
      provider: model.provider_id,
      local: model.local,
      free: model.free,
    }));
}

export function classifierChoices(models: readonly ModelCatalogEntry[]): ModelChoice[] {
  return [
    { value: "", label: vi.models.auto.classifierNone, provider: "" },
    ...classifierOptions(models).flatMap(({ backend, entries }) =>
      entries.map((entry) => ({ ...entry, provider: backend })),
    ),
  ];
}

export function filterChoices(choices: readonly ModelChoice[], query: string) {
  const terms = query.trim().toLowerCase().split(/\s+/);
  return choices.filter(({ label, value }) => {
    const text = `${label} ${value.replace("|", "/")}`.toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}

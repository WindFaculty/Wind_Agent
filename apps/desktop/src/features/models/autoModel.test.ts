import { expect, test } from "bun:test";
import type { HostSettings, ModelCatalogEntry } from "../../generated/protocol";
import {
  DEFAULT_ROUTING,
  addModel,
  autoModelForm,
  classifierChoices,
  classifierOptions,
  filterChoices,
  modelChoices,
  moveModel,
  parseClassifierValue,
  parseModelRefKey,
  removeModel,
  serializeAutoModel,
  serializeRouting,
  validateAutoModelForm,
} from "./autoModel";

const settings: HostSettings = {
  max_steps: 200,
  command_timeout_s: 120,
  external_agents: [],
  acp_agents: [],
  budgets: [],
  auto_model: {
    classifier: { backend: "ollama", model: "qwen2.5-coder:7b" },
    deadline_ms: 400,
    tiers: {
      light: [{ provider_id: "openrouter", model_id: "free" }],
      standard: [],
      strong: [{ provider_id: "anthropic", model_id: "claude" }],
    },
  },
  routing: {
    free_first: false,
    fallback_chain: [{ provider_id: "nvidia", model_id: "m" }],
    breaker: DEFAULT_ROUTING.breaker,
  },
};

function model(overrides: Partial<ModelCatalogEntry>): ModelCatalogEntry {
  return {
    provider_id: "openrouter",
    model_id: "m",
    display_name: "M",
    protocol: "openai_chat",
    supports_tools: true,
    supports_reasoning: false,
    has_key: true,
    ...overrides,
  };
}

test("the form mirrors auto_model and routing settings", () => {
  const form = autoModelForm(settings);
  expect(form.classifier).toBe("ollama|qwen2.5-coder:7b");
  expect(form.deadline).toBe("400");
  expect(form.tiers.strong).toEqual([{ provider_id: "anthropic", model_id: "claude" }]);
  expect(form.freeFirst).toBe(false);
  expect(form.fallbackChain).toHaveLength(1);
});

test("deadline validation follows the host range 50..5000 integers", () => {
  const form = autoModelForm(settings);
  expect(validateAutoModelForm({ ...form, deadline: "400" })).toBeNull();
  expect(validateAutoModelForm({ ...form, deadline: "50" })).toBeNull();
  expect(validateAutoModelForm({ ...form, deadline: "5000" })).toBeNull();
  expect(validateAutoModelForm({ ...form, deadline: "49" })).toBe("deadlineInvalid");
  expect(validateAutoModelForm({ ...form, deadline: "5001" })).toBe("deadlineInvalid");
  expect(validateAutoModelForm({ ...form, deadline: "400.5" })).toBe("deadlineInvalid");
  expect(validateAutoModelForm({ ...form, deadline: "" })).toBe("deadlineInvalid");
});

test("saving serialises classifier, deadline, ordered tiers and routing", () => {
  const form = autoModelForm(settings);
  const auto = serializeAutoModel({ ...form, deadline: "750" });
  expect(auto.deadline_ms).toBe(750);
  expect(auto.classifier).toEqual({ backend: "ollama", model: "qwen2.5-coder:7b" });
  expect(auto.tiers.light).toEqual([{ provider_id: "openrouter", model_id: "free" }]);

  const routing = serializeRouting({ ...form, freeFirst: true }, settings.routing);
  expect(routing.free_first).toBe(true);
  expect(routing.fallback_chain).toEqual([{ provider_id: "nvidia", model_id: "m" }]);
  expect(routing.breaker).toBe(DEFAULT_ROUTING.breaker);
  expect(routing.policy).toBeUndefined();

  const preserved = serializeRouting({ ...form, freeFirst: true }, {
    ...settings.routing!,
    policy: { adaptive_pacing: false, max_inflight_per_provider: 2 },
  });
  expect(preserved.policy).toEqual({ adaptive_pacing: false, max_inflight_per_provider: 2 });

  const none = serializeAutoModel({ ...form, classifier: "" });
  expect(none.classifier).toBeUndefined();
});

test("classifier parsing keeps only the three decision backends", () => {
  expect(parseClassifierValue("ollama|qwen")).toEqual({ backend: "ollama", model: "qwen" });
  expect(parseClassifierValue("openrouter|m")).toEqual({ backend: "openrouter", model: "m" });
  expect(parseClassifierValue("gemini|gemini-decision-1")).toEqual({
    backend: "gemini",
    model: "gemini-decision-1",
  });
  expect(parseClassifierValue("")).toBeUndefined();
  expect(parseClassifierValue("other|m")).toBeUndefined();
});

test("classifier options group local, openrouter and gemini models", () => {
  const models = [
    model({ provider_id: "ollama", model_id: "qwen", display_name: "Qwen", local: true }),
    model({ provider_id: "openrouter", model_id: "router", display_name: "Router" }),
    model({ provider_id: "gemini", model_id: "gem", display_name: "Gem" }),
  ];
  const groups = classifierOptions(models);
  expect(groups.map((group) => group.backend)).toEqual(["ollama", "openrouter", "gemini"]);
  expect(groups[0]?.entries.map((entry) => entry.value)).toContain("ollama|qwen");
  expect(groups[1]?.entries.map((entry) => entry.value)).toContain(
    "openrouter|perplexity/pplx-decider-v1.3:free",
  );
  expect(groups[2]?.entries.map((entry) => entry.value)).toContain("gemini|gemini-decision-1");
});

test("tier list helpers add, move and remove without duplicates", () => {
  const a = { provider_id: "p", model_id: "a" };
  const b = { provider_id: "p", model_id: "b" };
  expect(addModel([], a)).toEqual([a]);
  expect(addModel([a], a)).toEqual([a]);
  expect(addModel([a], b)).toEqual([a, b]);
  expect(moveModel([a, b], 0, 1)).toEqual([b, a]);
  expect(moveModel([a, b], 0, -1)).toEqual([a, b]);
  expect(moveModel([a, b], 1, 1)).toEqual([a, b]);
  expect(removeModel([a, b], 0)).toEqual([b]);
});

test("model search combines provider, id and display name in any case or order", () => {
  const choices = modelChoices([
    model({ provider_id: "nvidia", model_id: "org/a", display_name: "Atlas One", free: true }),
    model({ provider_id: "openrouter", model_id: "org/a", display_name: "Atlas One" }),
  ], []);
  expect(filterChoices(choices, " One  NVIDIA org/a ")).toEqual([choices[0]!]);
  expect(filterChoices(choices, "org/a")).toHaveLength(2);
  expect(filterChoices(choices, "openrouter/org/a")).toEqual([choices[1]!]);
  expect(filterChoices(choices, "missing")).toEqual([]);
  expect(filterChoices(choices, " ")).toEqual(choices);
  expect(choices[0]?.free).toBe(true);
});

test("Codex quota is reserved for direct choices outside Auto and fallback lists", () => {
  expect(modelChoices([model({ provider_id: "openai-codex", model_id: "gpt" })], [])).toEqual([]);
});

test("only exact provider/model pairs in the current list are omitted", () => {
  const models = [model({}), model({ provider_id: "custom", model_id: "m", local: true })];
  const choices = modelChoices(models, [{ provider_id: "openrouter", model_id: "m" }]);
  expect(choices).toHaveLength(1);
  expect(choices[0]).toMatchObject({ provider: "custom", local: true });
  expect(parseModelRefKey(choices[0]!.value)).toEqual({ provider_id: "custom", model_id: "m" });
  expect(modelChoices(models, [])).toHaveLength(2);
  expect(modelChoices([], [])).toEqual([]);
});

test("classifier search keeps built-in rules and decision defaults outside the chat catalogue", () => {
  const choices = classifierChoices([model({ provider_id: "nvidia" })]);
  expect(choices[0]?.value).toBe("");
  expect(filterChoices(choices, "nvidia")).toEqual([]);
  expect(filterChoices(choices, "openrouter decider")).toHaveLength(1);
  expect(parseClassifierValue(filterChoices(choices, "gemini")[0]!.value)).toEqual({
    backend: "gemini", model: "gemini-decision-1",
  });
});

test("policy form validates ranges and serializes edited GatewayPolicySettings", () => {
  const form = autoModelForm(settings);
  expect(form.policy.maxDerivedCandidates).toBe("12");
  expect(form.policy.adaptivePacing).toBe(true);
  expect(form.policy.qualityGuard).toBe(true);

  const invalid = {
    ...form,
    policyEdited: true,
    policy: { ...form.policy, maxDerivedCandidates: "0" },
  };
  expect(validateAutoModelForm(invalid)).toBe("policyInvalid");

  const edited = {
    ...form,
    policyEdited: true,
    policy: {
      ...form.policy,
      authQuarantineCooldownS: "120",
      quotaQuarantineCooldownS: "30",
      maxDerivedCandidates: "10",
      allBlockedWaitMs: "1500",
      adaptivePacing: false,
      pacingIntervalMs: "20",
      maxInflightPerProvider: "6",
      qualityGuard: false,
    },
  };
  expect(validateAutoModelForm(edited)).toBeNull();
  const routing = serializeRouting(edited, settings.routing);
  expect(routing.policy).toEqual({
    auth_quarantine_cooldown_s: 120,
    quota_quarantine_cooldown_s: 30,
    max_derived_candidates: 10,
    all_blocked_wait_ms: 1500,
    adaptive_pacing: false,
    pacing_interval_ms: 20,
    max_inflight_per_provider: 6,
    quality_guard: false,
  });
});

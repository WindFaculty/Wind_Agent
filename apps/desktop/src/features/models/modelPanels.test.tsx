import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { vi } from "../../i18n/vi";
import { createMockHost } from "../../ipc/mock";
import { AutoModelPanel } from "./AutoModelPanel";
import {
  ModelCatalog,
  filterCatalogModels,
  formatCompactPrice,
  formatContextWindow,
  modelPriceCategory,
} from "./ModelCatalog";
import {
  ProviderDashboardPanel,
  budgetUsagePercent,
  buildProviderDashboardCards,
} from "./ProviderDashboardPanel";
import { ProvidersPanel } from "./ProvidersPanel";
import { UsageView } from "./UsageView";
import { useBudgetStore } from "../../state/budgetStore";
import {
  disableAllModels,
  disabledKeys,
  selectFreeModels,
  setModelEnabled,
  useCatalogStore,
} from "../../state/catalogStore";
import { DEFAULT_HOST_SETTINGS, useSettingsStore } from "../../state/settingsStore";
import { modelRefKey } from "./autoModel";

test("paid and unknown models require opt-in, select free keeps manual paid choices", async () => {
  const { models } = await createMockHost().call("models/list", {});
  const free = models.find(m => m.free)!;
  const local = models.find(m => m.local)!;
  const paid = { ...free, free: false, provider_id: "paid",
    price: { input_usd_per_mtok: "1", output_usd_per_mtok: "2" } };
  const unknown = { ...paid, provider_id: "unknown", price: undefined };
  const catalog = [free, local, paid, unknown];
  expect(disabledKeys(catalog, {})).toEqual(new Set([modelRefKey(paid), modelRefKey(unknown)]));
  const off = setModelEnabled(setModelEnabled(DEFAULT_HOST_SETTINGS, free, false), local, false);
  const manual = setModelEnabled(off, paid, true);
  expect(manual.enabled_paid_models).toEqual([{ provider_id: "paid", model_id: paid.model_id }]);
  const all = selectFreeModels(manual, catalog);
  expect(disabledKeys(catalog, all)).toEqual(new Set([modelRefKey(unknown)]));
  expect(selectFreeModels(all, catalog)).toEqual(all);
  expect(setModelEnabled(all, paid, false).enabled_paid_models).toEqual([]);
  expect(disabledKeys([{ ...free, free: false }], all).has(modelRefKey(free))).toBe(true);
});

test("disableAllModels turns off free, local, and paid models and selectFreeModels restores free ones", async () => {
  const { models } = await createMockHost().call("models/list", {});
  const free = models.find(m => m.free)!;
  const local = models.find(m => m.local)!;
  const paid = {
    ...free,
    free: false,
    provider_id: "paid",
    price: { input_usd_per_mtok: "1", output_usd_per_mtok: "2" },
  };
  const catalog = [free, local, paid];
  const withPaid = setModelEnabled(DEFAULT_HOST_SETTINGS, paid, true);
  const none = disableAllModels(withPaid, catalog);
  expect(none.enabled_paid_models).toEqual([]);
  expect(disabledKeys(catalog, none)).toEqual(new Set(catalog.map(modelRefKey)));
  const restored = selectFreeModels(none, catalog);
  expect(disabledKeys(catalog, restored)).toEqual(new Set([modelRefKey(paid)]));
});

test("ModelCatalog renders clickable select-all-free and deselect-all buttons when free models are enabled", async () => {
  const host = createMockHost();
  const { models } = await host.call("models/list", {});
  const { providers } = await host.call("providers/list", {});
  useCatalogStore.setState({ models, loading: false, loaded: true });
  useSettingsStore.setState({ settings: DEFAULT_HOST_SETTINGS, loaded: true });
  const markup = renderToStaticMarkup(
    <ModelCatalog models={models} providers={providers} reload={() => {}} loading={false} />,
  );
  expect(markup).toContain('data-testid="select-all-free"');
  expect(markup).toContain('data-testid="deselect-all-models"');
  expect(markup).toContain('data-testid="refresh-model-catalog"');
  expect(markup).toContain('data-testid="catalog-price-filter"');
  expect(markup).not.toMatch(/disabled=""[^>]*data-testid="select-all-free"/);
  expect(markup).not.toMatch(/data-testid="select-all-free"[^>]*disabled=""/);
  expect(markup).not.toMatch(/disabled=""[^>]*data-testid="deselect-all-models"/);
  expect(markup).not.toMatch(/data-testid="deselect-all-models"[^>]*disabled=""/);
});

test("ModelCatalog filters by price category, scopes bulk selection, and renders model metadata", async () => {
  const host = createMockHost();
  const { models } = await host.call("models/list", {});
  const { providers } = await host.call("providers/list", {});
  const base = models[0]!;
  const customFree = {
    ...base,
    provider_id: "kiraai",
    model_id: "glm-5.3-flash-free",
    display_name: "GLM 5.3 Flash Free",
    free: true,
    local: false,
    price: { input_usd_per_mtok: "0", output_usd_per_mtok: "0" },
    context_window: 128_000,
    supports_tools: true,
    supports_reasoning: true,
  };
  const customPaid = {
    ...base,
    provider_id: "kiraai",
    model_id: "gpt-6-sol",
    display_name: "GPT-6 Sol",
    free: false,
    local: false,
    price: { input_usd_per_mtok: "2.5", output_usd_per_mtok: "10" },
    context_window: 1_000_000,
    supports_tools: true,
    supports_reasoning: false,
  };
  const customUnknown = {
    ...base,
    provider_id: "kiraai",
    model_id: "mystery-1",
    display_name: "Mystery 1",
    free: false,
    local: false,
    price: undefined,
    context_window: undefined,
    supports_tools: false,
    supports_reasoning: false,
  };
  const otherFree = {
    ...base,
    provider_id: "openrouter",
    model_id: "other:free",
    display_name: "Other Free",
    free: true,
    local: false,
    price: undefined,
  };
  const catalog = [customFree, customPaid, customUnknown, otherFree];
  const names = new Map([
    ["kiraai", "KiraAI"],
    ["openrouter", "OpenRouter"],
  ]);
  const disabled = disabledKeys(catalog, DEFAULT_HOST_SETTINGS);

  expect(modelPriceCategory(customFree)).toBe("free");
  expect(modelPriceCategory(customPaid)).toBe("paid");
  expect(modelPriceCategory(customUnknown)).toBe("unknown");
  expect(formatContextWindow(128_000)).toBe("128K");
  expect(formatContextWindow(1_000_000)).toBe("1M");
  expect(formatContextWindow(1_500_000)).toBe("1.5M");
  expect(formatContextWindow(undefined)).toBeNull();
  expect(formatCompactPrice(customPaid.price)).toBe("$2.5 / $10 / 1M");

  const kiraOnly = filterCatalogModels(catalog, names, disabled, {
    query: "",
    provider: "kiraai",
    price: "",
    status: "",
  });
  expect(kiraOnly).toHaveLength(3);
  expect(
    filterCatalogModels(catalog, names, disabled, {
      query: "",
      provider: "kiraai",
      price: "paid",
      status: "",
    }).map((m) => m.model_id),
  ).toEqual(["gpt-6-sol"]);
  expect(
    filterCatalogModels(catalog, names, disabled, {
      query: "",
      provider: "kiraai",
      price: "unknown",
      status: "",
    }).map((m) => m.model_id),
  ).toEqual(["mystery-1"]);

  // Scoped deselect on kiraai must leave openrouter models enabled.
  const afterScopedDisable = disableAllModels(DEFAULT_HOST_SETTINGS, kiraOnly);
  const afterDisabled = disabledKeys(catalog, afterScopedDisable);
  expect(afterDisabled.has(modelRefKey(customFree))).toBe(true);
  expect(afterDisabled.has(modelRefKey(otherFree))).toBe(false);

  // Scoped select-free on kiraai re-enables kiraai free models without touching paid/unknown.
  const afterScopedEnable = selectFreeModels(afterScopedDisable, kiraOnly);
  const afterEnabled = disabledKeys(catalog, afterScopedEnable);
  expect(afterEnabled.has(modelRefKey(customFree))).toBe(false);
  expect(afterEnabled.has(modelRefKey(customPaid))).toBe(true);
  expect(afterEnabled.has(modelRefKey(customUnknown))).toBe(true);

  useCatalogStore.setState({ models: catalog, loading: false, loaded: true });
  useSettingsStore.setState({ settings: DEFAULT_HOST_SETTINGS, loaded: true });
  const markup = renderToStaticMarkup(
    <ModelCatalog models={catalog} providers={providers} reload={() => {}} loading={false} />,
  );
  expect(markup).toContain("glm-5.3-flash-free");
  expect(markup).toContain("128K");
  expect(markup).toContain("1M");
  expect(markup).toContain("$2.5 / $10 / 1M");
  expect(markup).toContain(vi.models.tools);
  expect(markup).toContain(vi.models.reasoning);
});

test("provider and search rows show brand marks, with a generic symbol for custom providers", async () => {
  const host = createMockHost();
  const { providers } = await host.call("providers/list", {});
  const credentials = await host.call("credentials/status", {});
  const { models } = await host.call("models/list", {});
  const markup = renderToStaticMarkup(
    <ProvidersPanel providers={providers} credentials={credentials} models={models} onReload={() => {}} />,
  );
  for (const id of ["anthropic", "nvidia", "ollama", "openai", "openrouter", "gemini", "exa"]) {
    expect(markup).toContain(`data-brand="${id}"`);
  }
  expect(markup).toContain("lucide-blocks");
  expect(markup).not.toContain('data-brand="local-llm"');
  expect(markup).toContain(vi.models.authKinds.none);
  expect(markup).toContain(vi.models.keyMissing);
  expect(markup).toContain(vi.models.keyPresent);
  expect(markup).toContain(vi.models.testConnection);
  expect(markup).toContain('data-testid="edit-provider"');
  expect(markup.match(/data-testid="provider-model-count"/g)).toHaveLength(providers.length);
  // Ollama (noAuth) must not render a set-key button that the host always rejects.
  const ollamaSection = markup.slice(markup.indexOf('data-provider-id="ollama"'));
  const ollamaRow = ollamaSection.slice(0, ollamaSection.indexOf("</li>"));
  expect(ollamaRow).not.toContain('data-testid="set-key"');
  expect(ollamaRow).toContain(vi.models.testConnection);
});

test("ProvidersPanel renders custom provider protocol/host without duplicating identical name/id and propagates probe health", async () => {
  const customProvider = {
    id: "kiraai",
    name: "kiraai",
    protocol: "openai_chat" as const,
    protocols: ["openai_chat", "openai_responses", "anthropic_messages", "gemini_generate_content", "ollama"] as const,
    base_url: "https://api.kira.ai/v1",
    auth: "bearer" as const,
    builtin: false,
  };
  const credentials = [{ provider_id: "kiraai", has_key: true }];
  const markup = renderToStaticMarkup(
    <ProvidersPanel
      providers={[{ ...customProvider, protocols: [...customProvider.protocols] }]}
      credentials={credentials}
      models={[]}
      loading={true}
      probeHealth={{ kiraai: "healthy" }}
      onReload={() => {}}
    />,
  );
  expect(markup).toContain('<span class="provider-count">OpenAI Chat +4 · api.kira.ai · ');
  expect(markup).toContain('data-health="healthy"');
  expect(markup).toContain("is-spinning");
  expect(markup).toContain('data-testid="provider-protocols-picker"');
  expect(markup).toContain('data-testid="protocol-chip-gemini_generate_content"');
  expect(markup).toContain('data-testid="protocol-chip-ollama"');

  const cards = buildProviderDashboardCards({
    providers: [{ ...customProvider, protocols: [...customProvider.protocols] }],
    credentials,
    models: [],
    disabled: new Set(),
    usageGroups: [],
    budgets: [],
    probeHealth: { kiraai: "healthy" },
  });
  expect(cards[0]?.health).toBe("healthy");
});

test("empty automatic tiers explain defaults and offer independent pickers without rendering the catalogue", () => {
  const markup = renderToStaticMarkup(<AutoModelPanel />);
  expect(markup).toContain(vi.models.auto.defaultTiers);
  expect(markup).toContain(vi.models.auto.classifierNone);
  expect(markup).toContain('role="switch"');
  for (const id of ["tier-light", "tier-standard", "tier-strong", "fallback"]) {
    expect(markup).toContain(`data-testid="auto-${id}-add"`);
  }
  expect(markup).not.toContain('role="option"');
});

test("ProviderDashboardPanel computes per-provider usage/quota percentages and renders dashboard cards", async () => {
  const host = createMockHost();
  const { providers } = await host.call("providers/list", {});
  const credentials = await host.call("credentials/status", {});
  const { models } = await host.call("models/list", {});

  expect(budgetUsagePercent({ spent_usd: "1.25", reserved_usd: "0.25", limit_usd: "5.00" })).toBe(30);
  expect(budgetUsagePercent({ spent_usd: "8.00", reserved_usd: "0", limit_usd: "5.00" })).toBe(100);
  expect(budgetUsagePercent({ spent_usd: "1.00", reserved_usd: "0", limit_usd: "0" })).toBe(0);

  const target = providers.find(p => p.id !== "gemini" && p.id !== "exa")!;
  const cards = buildProviderDashboardCards({
    providers,
    credentials,
    models,
    disabled: new Set(),
    usageGroups: [
      {
        key: target.id,
        calls: 12,
        input_tokens: 40_000,
        output_tokens: 10_000,
        cache_tokens: 2_000,
        reasoning_tokens: 0,
        cost_usd: "0.45",
      },
    ],
    budgets: [
      {
        id: "b1",
        scope: "provider",
        provider_id: target.id,
        period: "day",
        spent_usd: "0.45",
        reserved_usd: "0.05",
        limit_usd: "2.00",
        state: "ok",
      },
    ],
  });
  const card = cards.find(c => c.provider.id === target.id);
  expect(card?.calls).toBe(12);
  expect(card?.totalTokens).toBe(50_000);
  expect(card?.usageSharePercent).toBe(100);
  expect(card?.budgets).toHaveLength(1);

  useCatalogStore.setState({ models, loading: false, loaded: true });
  useSettingsStore.setState({ settings: DEFAULT_HOST_SETTINGS, loaded: true });
  useBudgetStore.setState({
    statuses: [
      {
        id: "b1",
        scope: "provider",
        provider_id: target.id,
        period: "day",
        spent_usd: "0.45",
        reserved_usd: "0.05",
        limit_usd: "2.00",
        state: "ok",
      },
    ],
    loading: false,
    loaded: true,
  });

  const sampleBudgets = [
    {
      id: "b1",
      scope: "provider" as const,
      provider_id: target.id,
      period: "day" as const,
      spent_usd: "0.45",
      reserved_usd: "0.05",
      limit_usd: "2.00",
      state: "ok" as const,
    },
  ];
  const markup = renderToStaticMarkup(
    <ProviderDashboardPanel
      providers={providers}
      credentials={credentials}
      models={models}
      selectedProviderId={null}
      onSelectProvider={() => {}}
      budgetsOverride={sampleBudgets}
    />,
  );
  expect(markup).toContain('data-testid="provider-dashboard"');
  expect(markup).toContain('data-testid="provider-dashboard-kpis"');
  expect(markup).toContain('data-testid="provider-quota-item"');
  expect(markup).toContain("25%");
});

test("UsageView renders KPI strip, day/provider/model sections, and budget cards with progress", async () => {
  const { providers } = await createMockHost().call("providers/list", {});
  const markup = renderToStaticMarkup(
    <UsageView
      providers={providers}
      budgetsOverride={[
        {
          id: "b-total",
          scope: "total",
          period: "month",
          spent_usd: "4.00",
          reserved_usd: "1.00",
          limit_usd: "10.00",
          state: "warn",
        },
      ]}
    />,
  );
  expect(markup).toContain('data-testid="usage-view"');
  expect(markup).toContain('data-testid="usage-kpis"');
  expect(markup).toContain('data-testid="usage-bars-day"');
  expect(markup).toContain('data-testid="usage-bars-provider"');
  expect(markup).toContain('data-testid="usage-bars-model"');
  expect(markup).toContain('data-testid="budgets-panel"');
  expect(markup).toContain('data-testid="budget-warnings"');
  expect(markup).toContain('data-testid="budget-row"');
  expect(markup).toContain("50%");
});

test("ProviderDashboardPanel and ModelCatalog render live Google Gemini RPM/TPM/RPD rate limits", async () => {
  const host = createMockHost();
  const { providers } = await host.call("providers/list", {});
  const credentials = await host.call("credentials/status", {});
  const { models } = await host.call("models/list", {});

  const dashboardMarkup = renderToStaticMarkup(
    <ProviderDashboardPanel
      providers={providers}
      credentials={credentials}
      models={models}
      selectedProviderId="gemini"
      onSelectProvider={() => {}}
      budgetsOverride={[]}
    />,
  );
  expect(dashboardMarkup).toContain('data-testid="provider-ratelimit-section"');
  expect(dashboardMarkup).toContain('data-testid="provider-ratelimit-row"');
  expect(dashboardMarkup).toContain("Free Tier");
  expect(dashboardMarkup).toContain(vi.models.rateLimits.sourceApi);
  expect(dashboardMarkup).toContain("3 / 15");
  expect(dashboardMarkup).toContain("12 / 500");

  useCatalogStore.setState({ models, loading: false, loaded: true });
  useSettingsStore.setState({ settings: DEFAULT_HOST_SETTINGS, loaded: true });
  const catalogMarkup = renderToStaticMarkup(
    <ModelCatalog models={models} providers={providers} reload={() => {}} loading={false} />,
  );
  expect(catalogMarkup).toContain('data-testid="catalog-rate-badge"');
  expect(catalogMarkup).toContain("RPD 12/500");
});

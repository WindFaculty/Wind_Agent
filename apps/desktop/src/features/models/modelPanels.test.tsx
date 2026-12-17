import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { vi } from "../../i18n/vi";
import { createMockHost } from "../../ipc/mock";
import { AutoModelPanel } from "./AutoModelPanel";
import { ModelCatalog } from "./ModelCatalog";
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
  expect(markup).not.toMatch(/disabled=""[^>]*data-testid="select-all-free"/);
  expect(markup).not.toMatch(/data-testid="select-all-free"[^>]*disabled=""/);
  expect(markup).not.toMatch(/disabled=""[^>]*data-testid="deselect-all-models"/);
  expect(markup).not.toMatch(/data-testid="deselect-all-models"[^>]*disabled=""/);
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
  expect(markup.match(/data-testid="provider-model-count"/g)).toHaveLength(providers.length);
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

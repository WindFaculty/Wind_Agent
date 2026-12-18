import {
  Activity,
  AlertTriangle,
  Check,
  Clock,
  Coins,
  Cpu,
  Gauge,
  HardDrive,
  KeyRound,
  Plus,
  RefreshCw,
  ShieldAlert,
  SlidersHorizontal,
  Trash2,
  Zap,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Select } from "../../ui/Select";
import type {
  Budget,
  BudgetPeriod,
  BudgetStatus,
  CredentialStatus,
  HealthState,
  ModelCatalogEntry,
  ModelRateLimit,
  ModelRateLimitConfig,
  ProviderInfo,
  UsageGroup,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useBudgetStore } from "../../state/budgetStore";
import { isFree, useCatalogStore, useDisabledKeys } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import { modelRefKey } from "./autoModel";
import {
  budgetFormErrorLabel,
  budgetFromForm,
  budgetLabel,
  budgetStateClass,
  budgetStateLabel,
  budgetWarnings,
  validateBudgetForm,
} from "./budgets";
import { healthDotClass } from "./picker";
import { ProviderLogo } from "./ProviderLogo";
import {
  effectiveProviderHealth,
  isSearchProvider,
  normalizeProtocols,
  providerHealth,
} from "./providers";
import { formatTokenCount, formatUsd } from "./usage";

const RANGES = [1, 7, 30] as const;

export interface ProviderDashboardCardData {
  provider: ProviderInfo;
  hasKey: boolean;
  noAuth: boolean;
  ready: boolean;
  health: HealthState;
  retryAtMs?: number;
  totalModels: number;
  enabledModels: number;
  freeModels: number;
  calls: number;
  inputTokens: number;
  outputTokens: number;
  cacheTokens: number;
  reasoningTokens: number;
  totalTokens: number;
  costUsd: number;
  costText: string;
  usageSharePercent: number;
  budgets: BudgetStatus[];
  rateLimitModels: ModelCatalogEntry[];
}

export function rateLimitPercent(used: number, limit: number | undefined): number {
  if (limit === undefined || !Number.isFinite(limit)) return 0;
  if (limit <= 0) return used > 0 ? 100 : 100;
  return Math.min(100, Math.round((Math.max(0, used) / limit) * 100));
}

function rateLimitMeterTone(used: number, limit: number | undefined, exhausted: boolean): "ok" | "warn" | "danger" {
  if (exhausted) return "danger";
  if (limit === undefined) return "ok";
  if (limit === 0 || used >= limit) return "danger";
  if (used / limit >= 0.8) return "warn";
  return "ok";
}

function formatResetClock(resetAtMs: number): string {
  return new Date(resetAtMs).toLocaleTimeString("vi-VN", {
    hour: "2-digit",
    minute: "2-digit",
  });
}

function rateLimitSortScore(rl: ModelRateLimit): number {
  let score = 0;
  if (rl.daily_exhausted) score += 1_000_000;
  if (rl.cooldown_until_ms !== undefined && rl.cooldown_until_ms > Date.now()) score += 500_000;
  if (rl.source !== undefined) score += 100_000;
  score += Number(rl.rpd_used) * 100 + Number(rl.rpm_used) * 10;
  return score;
}

export function budgetUsagePercent(status: Pick<BudgetStatus, "spent_usd" | "reserved_usd" | "limit_usd">): number {
  const limit = Number(status.limit_usd);
  if (!Number.isFinite(limit) || limit <= 0) return 0;
  const used = Math.max(0, Number(status.spent_usd) || 0) + Math.max(0, Number(status.reserved_usd) || 0);
  return Math.min(100, Math.round((used / limit) * 100));
}

function parseCost(cost: string | undefined): number {
  if (!cost) return 0;
  const n = Number(cost);
  return Number.isFinite(n) ? n : 0;
}

function formatRetryClock(retryAtMs: number): string {
  return new Date(retryAtMs).toLocaleTimeString("vi-VN", {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function buildProviderDashboardCards({
  providers,
  credentials,
  models,
  disabled,
  usageGroups,
  budgets,
  probeHealth,
}: {
  providers: readonly ProviderInfo[];
  credentials: readonly CredentialStatus[];
  models: readonly ModelCatalogEntry[];
  disabled: ReadonlySet<string>;
  usageGroups: readonly UsageGroup[];
  budgets: readonly BudgetStatus[];
  probeHealth?: Readonly<Record<string, HealthState>>;
}): ProviderDashboardCardData[] {
  const aiProviders = providers.filter((p) => !isSearchProvider(p.id));
  const keyMap = new Map(credentials.map((c) => [c.provider_id, c.has_key]));
  const usageMap = new Map(usageGroups.map((g) => [g.key, g]));

  const raw = aiProviders.map((provider) => {
    const owned = models.filter((m) => m.provider_id === provider.id);
    const enabledCount = owned.filter((m) => !disabled.has(modelRefKey(m))).length;
    const freeCount = owned.filter(isFree).length;
    const noAuth = provider.auth === "none";
    const hasKey = keyMap.get(provider.id) ?? false;
    const health = effectiveProviderHealth(providerHealth(owned), probeHealth?.[provider.id]);
    const retryTimes = owned
      .map((m) => (m.health?.retry_at_ms === undefined ? 0 : Number(m.health.retry_at_ms)))
      .filter((t) => t > 0);
    const retryAtMs = retryTimes.length > 0 ? Math.max(...retryTimes) : undefined;

    const usage = usageMap.get(provider.id);
    const calls = usage ? Number(usage.calls) : 0;
    const inputTokens = usage ? Number(usage.input_tokens) : 0;
    const outputTokens = usage ? Number(usage.output_tokens) : 0;
    const cacheTokens = usage ? Number(usage.cache_tokens) : 0;
    const reasoningTokens = usage ? Number(usage.reasoning_tokens) : 0;
    const totalTokens = inputTokens + outputTokens;
    const costUsd = parseCost(usage?.cost_usd);
    const costText = usage?.cost_usd !== undefined ? formatUsd(usage.cost_usd) : vi.models.dashboard.zeroUsd;

    const providerBudgets = budgets.filter(
      (b) => b.scope === "provider" && b.provider_id === provider.id,
    );
    const rateLimitModels = owned
      .filter((m) => m.rate_limit !== undefined)
      .sort((a, b) => rateLimitSortScore(b.rate_limit!) - rateLimitSortScore(a.rate_limit!));

    return {
      provider,
      hasKey,
      noAuth,
      ready: (hasKey || noAuth) && health !== "open",
      health,
      ...(retryAtMs === undefined ? {} : { retryAtMs }),
      totalModels: owned.length,
      enabledModels: enabledCount,
      freeModels: freeCount,
      calls,
      inputTokens,
      outputTokens,
      cacheTokens,
      reasoningTokens,
      totalTokens,
      costUsd,
      costText,
      usageSharePercent: 0,
      budgets: providerBudgets,
      rateLimitModels,
    };
  });

  const sumTokens = raw.reduce((acc, card) => acc + card.totalTokens, 0);
  const sumCalls = raw.reduce((acc, card) => acc + card.calls, 0);

  return raw.map((card) => {
    const share =
      sumTokens > 0
        ? Math.round((card.totalTokens / sumTokens) * 100)
        : sumCalls > 0
          ? Math.round((card.calls / sumCalls) * 100)
          : 0;
    return { ...card, usageSharePercent: share };
  });
}

function QuotaProgressItem({
  status,
  busy,
  onRemove,
  showScope = false,
}: {
  status: BudgetStatus;
  busy: boolean;
  onRemove: (id: string) => void;
  showScope?: boolean;
}) {
  const pct = budgetUsagePercent(status);
  const stateCls = budgetStateClass(status.state);
  const reserved = Number(status.reserved_usd);
  const periodTitle =
    status.period === "day" ? vi.models.dashboard.periodDay : vi.models.dashboard.periodMonth;
  const title = showScope
    ? budgetLabel({
        scope: status.scope,
        period: status.period,
        ...(status.provider_id === undefined ? {} : { provider_id: status.provider_id }),
      })
    : periodTitle;

  return (
    <div
      className={`pd-quota-item pd-quota-${stateCls}`}
      data-testid="provider-quota-item"
      data-state={status.state}
    >
      <div className="pd-quota-row">
        <span className="pd-quota-title">{title}</span>
        <span className={`pd-state-pill pd-pill-${stateCls}`}>{budgetStateLabel(status.state)}</span>
        <span className="pd-quota-amount">
          {vi.models.budgets.spent(formatUsd(status.spent_usd), formatUsd(status.limit_usd))}
        </span>
        <span className="pd-quota-pct">{vi.models.dashboard.quotaPercent(pct)}</span>
        <button
          type="button"
          className="ghost icon-button pd-quota-remove"
          aria-label={vi.models.budgets.remove}
          title={vi.models.budgets.remove}
          disabled={busy}
          onClick={() => onRemove(status.id)}
        >
          <Trash2 size={13} aria-hidden="true" />
        </button>
      </div>
      <div className="pd-progress-track" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
        <span className={`pd-progress-fill pd-fill-${stateCls}`} style={{ width: `${pct}%` }} />
      </div>
      {Number.isFinite(reserved) && reserved > 0 ? (
        <span className="pd-quota-reserved">
          {vi.models.dashboard.reservedNote(formatUsd(status.reserved_usd))}
        </span>
      ) : null}
    </div>
  );
}

export function ProviderDashboardPanel({
  providers,
  credentials,
  models,
  selectedProviderId,
  onSelectProvider,
  budgetsOverride,
  probeHealth,
}: {
  providers: ProviderInfo[];
  credentials: CredentialStatus[];
  models: ModelCatalogEntry[];
  selectedProviderId: string | null;
  onSelectProvider: (id: string | null) => void;
  budgetsOverride?: readonly BudgetStatus[];
  probeHealth?: Readonly<Record<string, HealthState>>;
}) {
  const usageRevision = useHostStore((state) => state.usageRevision);
  const storeStatuses = useBudgetStore((state) => state.statuses);
  const statuses = budgetsOverride ?? storeStatuses;
  const loadBudgets = useBudgetStore((state) => state.load);
  const saveSettings = useSettingsStore((state) => state.save);
  const disabled = useDisabledKeys();

  const [days, setDays] = useState<(typeof RANGES)[number]>(7);
  const [usageGroups, setUsageGroups] = useState<UsageGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [addingFor, setAddingFor] = useState<string | null>(null);
  const [period, setPeriod] = useState<BudgetPeriod>("day");
  const [limit, setLimit] = useState("");
  const [formError, setFormError] = useState<string | null>(null);
  const [savingBudget, setSavingBudget] = useState(false);
  const [expandedRl, setExpandedRl] = useState<Record<string, boolean>>({});
  const [editingRlKey, setEditingRlKey] = useState<string | null>(null);
  const [rlRpm, setRlRpm] = useState("");
  const [rlTpm, setRlTpm] = useState("");
  const [rlRpd, setRlRpd] = useState("");
  const [rlError, setRlError] = useState<string | null>(null);
  const [savingRl, setSavingRl] = useState(false);

  const loadData = useCallback(async () => {
    setLoading(true);
    setError(null);
    const to = Date.now();
    const from = to - days * 24 * 60 * 60 * 1000;
    try {
      const [usageResult, modelsResult] = await Promise.all([
        activeHost().call("usage/summary", { from, to, group_by: "provider" }),
        activeHost().call("models/list", {}),
        loadBudgets(activeHost()),
      ]);
      setUsageGroups(usageResult.groups);
      useCatalogStore.getState().setModels(modelsResult.models);
    } catch {
      setError(vi.models.dashboard.loadFailed);
    } finally {
      setLoading(false);
    }
  }, [days, loadBudgets]);

  useEffect(() => {
    void loadData();
  }, [loadData, usageRevision]);

  const cards = useMemo(
    () =>
      buildProviderDashboardCards({
        providers,
        credentials,
        models,
        disabled,
        usageGroups,
        budgets: statuses,
        ...(probeHealth === undefined ? {} : { probeHealth }),
      }),
    [providers, credentials, models, disabled, usageGroups, statuses, probeHealth],
  );

  const globalBudgets = useMemo(
    () => statuses.filter((b) => b.scope !== "provider"),
    [statuses],
  );
  const warnings = useMemo(() => budgetWarnings(statuses), [statuses]);

  const visibleCards = useMemo(() => {
    if (!selectedProviderId) return cards;
    const match = cards.filter((c) => c.provider.id === selectedProviderId);
    return match.length > 0 ? match : cards;
  }, [cards, selectedProviderId]);

  const totals = useMemo(() => {
    const spend = cards.reduce((acc, c) => acc + c.costUsd, 0);
    const input = cards.reduce((acc, c) => acc + c.inputTokens, 0);
    const output = cards.reduce((acc, c) => acc + c.outputTokens, 0);
    const calls = cards.reduce((acc, c) => acc + c.calls, 0);
    const ready = cards.filter((c) => c.ready).length;
    return { spend, input, output, tokens: input + output, calls, ready, total: cards.length };
  }, [cards]);

  async function mutateBudgets(update: (budgets: Budget[]) => Budget[]) {
    setSavingBudget(true);
    setFormError(null);
    try {
      await saveSettings(activeHost(), (current) => ({
        ...current,
        budgets: update(current.budgets ?? []),
      }));
      if (useSettingsStore.getState().error === undefined) {
        await loadBudgets(activeHost());
        return true;
      }
      setFormError(vi.models.budgets.saveFailed);
      return false;
    } catch {
      setFormError(vi.models.budgets.saveFailed);
      return false;
    } finally {
      setSavingBudget(false);
    }
  }

  async function submitProviderQuota(providerId: string) {
    const values = { scope: "provider" as const, providerId, period, limit };
    const err = validateBudgetForm(values);
    if (err !== null) {
      setFormError(budgetFormErrorLabel(err));
      return;
    }
    const ok = await mutateBudgets((existing) => [...existing, budgetFromForm(values, existing)]);
    if (ok) {
      setAddingFor(null);
      setLimit("");
      setFormError(null);
    }
  }

  async function removeBudget(id: string) {
    await mutateBudgets((existing) => existing.filter((b) => b.id !== id));
  }

  function parseOptionalInt(raw: string): number | undefined | null {
    const trimmed = raw.trim();
    if (trimmed.length === 0) return undefined;
    if (!/^\d+$/.test(trimmed)) return null;
    const value = Number(trimmed);
    return Number.isSafeInteger(value) && value >= 0 ? value : null;
  }

  async function saveModelRateLimit(model: ModelCatalogEntry, clear = false) {
    setSavingRl(true);
    setRlError(null);
    let nextEntry: ModelRateLimitConfig | null = null;
    if (!clear) {
      const rpm = parseOptionalInt(rlRpm);
      const tpm = parseOptionalInt(rlTpm);
      const rpd = parseOptionalInt(rlRpd);
      if (rpm === null || tpm === null || rpd === null) {
        setRlError(vi.models.rateLimits.invalidNumber);
        setSavingRl(false);
        return;
      }
      if (rpm !== undefined || tpm !== undefined || rpd !== undefined) {
        nextEntry = {
          provider_id: model.provider_id,
          model_id: model.model_id,
          ...(rpm === undefined ? {} : { rpm }),
          ...(tpm === undefined ? {} : { tpm }),
          ...(rpd === undefined ? {} : { rpd }),
        };
      }
    }
    try {
      await saveSettings(activeHost(), (current) => {
        const filtered = (current.rate_limits ?? []).filter(
          (item) => !(item.provider_id === model.provider_id && item.model_id === model.model_id),
        );
        return {
          ...current,
          rate_limits: nextEntry === null ? filtered : [...filtered, nextEntry],
        };
      });
      if (useSettingsStore.getState().error === undefined) {
        const refreshed = await activeHost().call("models/list", {});
        useCatalogStore.getState().setModels(refreshed.models);
        setEditingRlKey(null);
        setRlError(null);
      } else {
        setRlError(vi.models.rateLimits.saveFailed);
      }
    } catch {
      setRlError(vi.models.rateLimits.saveFailed);
    } finally {
      setSavingRl(false);
    }
  }

  const now = Date.now();

  return (
    <section className="panel provider-dashboard" data-testid="provider-dashboard">
      <header className="pd-header">
        <div className="pd-header-main">
          <h2>
            <Gauge size={18} aria-hidden="true" />
            <span>{vi.models.dashboard.title}</span>
          </h2>
          <p>{vi.models.dashboard.subtitle}</p>
        </div>
        <div className="pd-header-controls">
          <div className="segmented pd-ranges" role="group" aria-label={vi.usage.rangeLabel}>
            {RANGES.map((range) => (
              <button
                key={range}
                type="button"
                className={`ghost small${days === range ? " is-active" : ""}`}
                aria-pressed={days === range}
                onClick={() => setDays(range)}
              >
                {range === 1 ? vi.models.dashboard.today : vi.usage.range(range)}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="ghost icon-button"
            aria-label={vi.models.dashboard.refresh}
            title={vi.models.dashboard.refresh}
            disabled={loading}
            onClick={() => void loadData()}
          >
            <RefreshCw size={14} aria-hidden="true" />
          </button>
        </div>
      </header>

      <div className="pd-kpis" data-testid="provider-dashboard-kpis">
        <div className="pd-kpi">
          <span className="pd-kpi-label">
            <Coins size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.totalSpend}</span>
          </span>
          <strong className="pd-kpi-value">{formatUsd(String(totals.spend))}</strong>
          {warnings.length > 0 ? (
            <span className="pd-kpi-sub pd-kpi-warn">
              <AlertTriangle size={12} aria-hidden="true" />
              <span>{vi.status.budgetWarning(warnings.length)}</span>
            </span>
          ) : (
            <span className="pd-kpi-sub">{days === 1 ? vi.models.dashboard.today : vi.usage.range(days)}</span>
          )}
        </div>

        <div className="pd-kpi">
          <span className="pd-kpi-label">
            <Zap size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.totalTokens}</span>
          </span>
          <strong className="pd-kpi-value">{formatTokenCount(totals.tokens)}</strong>
          <span className="pd-kpi-sub">
            {vi.models.dashboard.tokenBreakdown(
              formatTokenCount(totals.input),
              formatTokenCount(totals.output),
            )}
          </span>
        </div>

        <div className="pd-kpi">
          <span className="pd-kpi-label">
            <Activity size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.totalCalls}</span>
          </span>
          <strong className="pd-kpi-value">{totals.calls.toLocaleString("vi-VN")}</strong>
          <span className="pd-kpi-sub">{vi.models.dashboard.callsCount(totals.calls)}</span>
        </div>

        <div className="pd-kpi">
          <span className="pd-kpi-label">
            <Cpu size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.readyProviders}</span>
          </span>
          <strong className="pd-kpi-value">
            {vi.models.dashboard.readyValue(totals.ready, totals.total)}
          </strong>
          <span className="pd-kpi-sub">{vi.models.modelCount(models.length)}</span>
        </div>
      </div>

      {globalBudgets.length > 0 ? (
        <div className="pd-global-quotas" data-testid="provider-global-quotas">
          <h3>{vi.models.dashboard.globalQuotas}</h3>
          <div className="pd-quota-list">
            {globalBudgets.map((status) => (
              <QuotaProgressItem
                key={status.id}
                status={status}
                busy={savingBudget}
                onRemove={(id) => void removeBudget(id)}
                showScope
              />
            ))}
          </div>
        </div>
      ) : null}

      {cards.length > 1 ? (
        <div className="pd-filters" role="group" aria-label={vi.models.dashboard.filterByProvider}>
          <button
            type="button"
            className={`pd-filter-pill${selectedProviderId === null ? " is-active" : ""}`}
            aria-pressed={selectedProviderId === null}
            onClick={() => onSelectProvider(null)}
          >
            {vi.models.dashboard.allProviders}
          </button>
          {cards.map((card) => (
            <button
              key={card.provider.id}
              type="button"
              className={`pd-filter-pill${selectedProviderId === card.provider.id ? " is-active" : ""}`}
              aria-pressed={selectedProviderId === card.provider.id}
              onClick={() =>
                onSelectProvider(selectedProviderId === card.provider.id ? null : card.provider.id)
              }
            >
              <span className={`health-dot ${healthDotClass(card.health)}`} aria-hidden="true" />
              <span>{card.provider.name}</span>
            </button>
          ))}
        </div>
      ) : null}

      {error ? <p className="error-text pd-inline-msg" role="alert">{error}</p> : null}

      {visibleCards.length === 0 ? (
        <p className="muted pd-empty">{vi.models.dashboard.emptyProviders}</p>
      ) : (
        <div className="pd-grid" data-testid="provider-dashboard-grid">
          {visibleCards.map((card) => {
            const KeyIcon = card.noAuth ? HardDrive : card.hasKey ? Check : KeyRound;
            const isAdding = addingFor === card.provider.id;
            const coolingDown = card.health === "open" && card.retryAtMs !== undefined && card.retryAtMs > now;
            return (
              <article
                key={card.provider.id}
                className={`pd-card${selectedProviderId === card.provider.id ? " is-selected" : ""}`}
                data-testid="provider-dashboard-card"
                data-provider-id={card.provider.id}
              >
                <div className="pd-card-head">
                  <div className="pd-card-identity">
                    <ProviderLogo id={card.provider.id} />
                    <div className="pd-card-title">
                      <strong>{card.provider.name}</strong>
                      <span className="pd-card-protocols">
                        {normalizeProtocols(card.provider.protocol, card.provider.protocols).map((proto, idx) => (
                          <span
                            key={proto}
                            className={`pd-card-protocol${idx === 0 ? " is-primary" : ""}`}
                            title={vi.models.protocols[proto]}
                          >
                            {vi.models.protocolsShort[proto]}
                          </span>
                        ))}
                      </span>
                    </div>
                  </div>
                  <div className="pd-card-badges">
                    <span className={`pd-health-badge pd-health-${card.health}`}>
                      <span className={`health-dot ${healthDotClass(card.health)}`} aria-hidden="true" />
                      <span>
                        {coolingDown && card.retryAtMs
                          ? vi.models.dashboard.cooldownUntil(formatRetryClock(card.retryAtMs))
                          : vi.chat.health[card.health]}
                      </span>
                    </span>
                    <span
                      className="key-state"
                      data-auth={card.noAuth ? "none" : card.hasKey ? "stored" : "missing"}
                    >
                      <KeyIcon size={12} aria-hidden="true" />
                      {card.noAuth
                        ? vi.models.authKinds.none
                        : card.hasKey
                          ? vi.models.keyPresent
                          : vi.models.keyMissing}
                    </span>
                  </div>
                </div>

                <div className="pd-card-metrics">
                  <div className="pd-metric">
                    <span className="pd-metric-label">{vi.models.dashboard.modelsLabel}</span>
                    <strong>{vi.models.dashboard.modelsEnabled(card.enabledModels, card.totalModels)}</strong>
                    {card.freeModels > 0 ? (
                      <span className="pd-metric-sub">{vi.models.dashboard.freeModels(card.freeModels)}</span>
                    ) : null}
                  </div>
                  <div className="pd-metric">
                    <span className="pd-metric-label">{vi.models.dashboard.tokensLabel}</span>
                    <strong>{formatTokenCount(card.totalTokens)}</strong>
                    <span className="pd-metric-sub">
                      {card.calls > 0
                        ? vi.models.dashboard.tokenBreakdown(
                            formatTokenCount(card.inputTokens),
                            formatTokenCount(card.outputTokens),
                          )
                        : vi.models.dashboard.callsCount(0)}
                    </span>
                  </div>
                  <div className="pd-metric">
                    <span className="pd-metric-label">{vi.models.dashboard.spendLabel}</span>
                    <strong>{card.costText}</strong>
                    <span className="pd-metric-sub">{vi.models.dashboard.callsCount(card.calls)}</span>
                  </div>
                </div>

                {card.cacheTokens > 0 || card.reasoningTokens > 0 ? (
                  <div className="pd-extra-tokens">
                    {card.cacheTokens > 0 ? (
                      <span>{vi.models.dashboard.cacheTokens(formatTokenCount(card.cacheTokens))}</span>
                    ) : null}
                    {card.reasoningTokens > 0 ? (
                      <span>{vi.models.dashboard.reasoningTokens(formatTokenCount(card.reasoningTokens))}</span>
                    ) : null}
                  </div>
                ) : null}

                <div className="pd-share-row">
                  <div className="pd-progress-track pd-share-track">
                    <span className="pd-progress-fill pd-fill-accent" style={{ width: `${card.usageSharePercent}%` }} />
                  </div>
                  <span className="pd-share-label">
                    {card.calls > 0
                      ? vi.models.dashboard.usageShare(card.usageSharePercent)
                      : vi.models.dashboard.noUsageYet}
                  </span>
                </div>

                {card.rateLimitModels.length > 0 ? (() => {
                  const firstRl = card.rateLimitModels[0]!.rate_limit!;
                  const detectedTier = card.rateLimitModels.find((m) => m.rate_limit?.tier)?.rate_limit?.tier;
                  const isExpanded = expandedRl[card.provider.id] === true;
                  const visibleRl = isExpanded ? card.rateLimitModels : card.rateLimitModels.slice(0, 4);
                  const hiddenCount = card.rateLimitModels.length - visibleRl.length;
                  return (
                    <div className="pd-ratelimit-section" data-testid="provider-ratelimit-section">
                      <div className="pd-rl-head">
                        <span className="pd-quota-heading">{vi.models.rateLimits.title}</span>
                        <div className="pd-rl-head-meta">
                          {detectedTier ? <span className="pd-rl-tier">{detectedTier}</span> : null}
                          {firstRl.rpd_reset_at_ms !== undefined ? (
                            <span className="pd-rl-reset">
                              <Clock size={11} aria-hidden="true" />
                              <span>{vi.models.rateLimits.resetAt(formatResetClock(Number(firstRl.rpd_reset_at_ms)))}</span>
                            </span>
                          ) : null}
                        </div>
                      </div>
                      <div className="pd-rl-list">
                        {visibleRl.map((model) => {
                          const rl = model.rate_limit!;
                          const rowKey = modelRefKey(model);
                          const isEditing = editingRlKey === rowKey;
                          const cooldownSecs =
                            rl.cooldown_until_ms !== undefined && Number(rl.cooldown_until_ms) > now
                              ? Math.ceil((Number(rl.cooldown_until_ms) - now) / 1000)
                              : 0;
                          const statusTone = rl.daily_exhausted
                            ? "danger"
                            : cooldownSecs > 0
                              ? "warn"
                              : "ok";
                          const statusLabel = rl.daily_exhausted
                            ? vi.models.rateLimits.dailyExhausted
                            : cooldownSecs > 0
                              ? vi.models.rateLimits.coolingDown(cooldownSecs)
                              : vi.models.rateLimits.ready;
                          const sourceLabel =
                            rl.source === "api"
                              ? vi.models.rateLimits.sourceApi
                              : rl.source === "manual"
                                ? vi.models.rateLimits.sourceManual
                                : vi.models.rateLimits.sourceLiveOnly;
                          const meters = [
                            {
                              id: "rpm",
                              label: vi.models.rateLimits.rpm,
                              used: Number(rl.rpm_used),
                              limit: rl.rpm_limit === undefined ? undefined : Number(rl.rpm_limit),
                              usedText: Number(rl.rpm_used).toLocaleString("vi-VN"),
                              limitText: rl.rpm_limit === undefined ? undefined : Number(rl.rpm_limit).toLocaleString("vi-VN"),
                              exhausted: rl.rpm_limit === 0,
                            },
                            {
                              id: "tpm",
                              label: vi.models.rateLimits.tpm,
                              used: Number(rl.tpm_used),
                              limit: rl.tpm_limit === undefined ? undefined : Number(rl.tpm_limit),
                              usedText: formatTokenCount(Number(rl.tpm_used)),
                              limitText: rl.tpm_limit === undefined ? undefined : formatTokenCount(Number(rl.tpm_limit)),
                              exhausted: rl.tpm_limit === 0,
                            },
                            {
                              id: "rpd",
                              label: vi.models.rateLimits.rpd,
                              used: Number(rl.rpd_used),
                              limit: rl.rpd_limit === undefined ? undefined : Number(rl.rpd_limit),
                              usedText: Number(rl.rpd_used).toLocaleString("vi-VN"),
                              limitText: rl.rpd_limit === undefined ? undefined : Number(rl.rpd_limit).toLocaleString("vi-VN"),
                              exhausted: rl.daily_exhausted || rl.rpd_limit === 0,
                            },
                          ];
                          return (
                            <div
                              key={rowKey}
                              className={`pd-rl-row pd-rl-${statusTone}`}
                              data-testid="provider-ratelimit-row"
                              data-model-id={model.model_id}
                            >
                              <div className="pd-rl-row-top">
                                <strong className="pd-rl-model" title={model.model_id}>
                                  {model.display_name}
                                </strong>
                                <span className={`pd-state-pill pd-pill-${statusTone}`}>
                                  {statusLabel}
                                </span>
                                <span className="pd-rl-source">{sourceLabel}</span>
                                <button
                                  type="button"
                                  className="ghost small pd-rl-edit-btn"
                                  data-testid="provider-ratelimit-edit"
                                  onClick={() => {
                                    if (isEditing) {
                                      setEditingRlKey(null);
                                      setRlError(null);
                                    } else {
                                      setEditingRlKey(rowKey);
                                      setRlRpm(rl.rpm_limit === undefined ? "" : String(rl.rpm_limit));
                                      setRlTpm(rl.tpm_limit === undefined ? "" : String(rl.tpm_limit));
                                      setRlRpd(rl.rpd_limit === undefined ? "" : String(rl.rpd_limit));
                                      setRlError(null);
                                    }
                                  }}
                                >
                                  <SlidersHorizontal size={11} aria-hidden="true" />
                                  <span>{vi.models.rateLimits.edit}</span>
                                </button>
                              </div>
                              <div className="pd-rl-meters">
                                {meters.map((meter) => {
                                  const pct = rateLimitPercent(meter.used, meter.limit);
                                  const tone = rateLimitMeterTone(meter.used, meter.limit, meter.exhausted);
                                  return (
                                    <div key={meter.id} className="pd-rl-meter">
                                      <div className="pd-rl-meter-top">
                                        <span className="pd-rl-meter-label">{meter.label}</span>
                                        <span className="pd-rl-meter-val">
                                          {meter.limitText !== undefined
                                            ? vi.models.rateLimits.usedOf(meter.usedText, meter.limitText)
                                            : vi.models.rateLimits.usedOnly(meter.usedText)}
                                        </span>
                                      </div>
                                      <div className="pd-progress-track">
                                        <span
                                          className={`pd-progress-fill pd-fill-${tone}`}
                                          style={{ width: `${meter.limit !== undefined ? pct : meter.used > 0 ? 12 : 0}%` }}
                                        />
                                      </div>
                                    </div>
                                  );
                                })}
                              </div>
                              {isEditing ? (
                                <form
                                  className="pd-rl-form"
                                  data-testid="provider-ratelimit-form"
                                  onSubmit={(event) => {
                                    event.preventDefault();
                                    void saveModelRateLimit(model);
                                  }}
                                >
                                  <input
                                    inputMode="numeric"
                                    value={rlRpm}
                                    placeholder={vi.models.rateLimits.rpmPlaceholder}
                                    aria-label={vi.models.rateLimits.rpm}
                                    onChange={(e) => {
                                      setRlRpm(e.target.value);
                                      setRlError(null);
                                    }}
                                  />
                                  <input
                                    inputMode="numeric"
                                    value={rlTpm}
                                    placeholder={vi.models.rateLimits.tpmPlaceholder}
                                    aria-label={vi.models.rateLimits.tpm}
                                    onChange={(e) => {
                                      setRlTpm(e.target.value);
                                      setRlError(null);
                                    }}
                                  />
                                  <input
                                    inputMode="numeric"
                                    value={rlRpd}
                                    placeholder={vi.models.rateLimits.rpdPlaceholder}
                                    aria-label={vi.models.rateLimits.rpd}
                                    onChange={(e) => {
                                      setRlRpd(e.target.value);
                                      setRlError(null);
                                    }}
                                  />
                                  <button type="submit" className="primary small" disabled={savingRl}>
                                    {vi.models.rateLimits.save}
                                  </button>
                                  <button
                                    type="button"
                                    className="ghost small"
                                    disabled={savingRl}
                                    onClick={() => void saveModelRateLimit(model, true)}
                                  >
                                    {vi.models.rateLimits.clear}
                                  </button>
                                  {rlError ? (
                                    <p className="error-text pd-inline-msg" role="alert">{rlError}</p>
                                  ) : null}
                                </form>
                              ) : null}
                            </div>
                          );
                        })}
                      </div>
                      {card.rateLimitModels.length > 4 ? (
                        <button
                          type="button"
                          className="ghost small pd-rl-more"
                          onClick={() =>
                            setExpandedRl((prev) => ({
                              ...prev,
                              [card.provider.id]: !isExpanded,
                            }))
                          }
                        >
                          {isExpanded
                            ? vi.models.rateLimits.showLess
                            : vi.models.rateLimits.showMore(hiddenCount)}
                        </button>
                      ) : null}
                      <p className="pd-rl-hint">{vi.models.rateLimits.hint}</p>
                    </div>
                  );
                })() : null}

                <div className="pd-quota-section">
                  <div className="pd-quota-head">
                    <span className="pd-quota-heading">{vi.models.dashboard.quotaTitle}</span>
                    {!isAdding ? (
                      <button
                        type="button"
                        className="ghost small pd-quota-add-btn"
                        data-testid="provider-add-quota"
                        onClick={() => {
                          setAddingFor(card.provider.id);
                          setPeriod("day");
                          setLimit("");
                          setFormError(null);
                        }}
                      >
                        <Plus size={12} aria-hidden="true" />
                        <span>
                          {card.budgets.length > 0
                            ? vi.models.dashboard.addQuota
                            : vi.models.dashboard.setQuota}
                        </span>
                      </button>
                    ) : null}
                  </div>

                  {card.budgets.length === 0 && !isAdding ? (
                    <p className="pd-quota-empty">{vi.models.dashboard.noQuota}</p>
                  ) : null}

                  {card.budgets.length > 0 ? (
                    <div className="pd-quota-list">
                      {card.budgets.map((status) => (
                        <QuotaProgressItem
                          key={status.id}
                          status={status}
                          busy={savingBudget}
                          onRemove={(id) => void removeBudget(id)}
                        />
                      ))}
                    </div>
                  ) : null}

                  {isAdding ? (
                    <form
                      className="pd-quota-form"
                      data-testid="provider-quota-form"
                      onSubmit={(event) => {
                        event.preventDefault();
                        void submitProviderQuota(card.provider.id);
                      }}
                    >
                      <Select<BudgetPeriod>
                        size="sm"
                        aria-label={vi.models.budgets.period}
                        value={period}
                        options={[
                          { value: "day", label: vi.models.dashboard.periodDay },
                          { value: "month", label: vi.models.dashboard.periodMonth },
                        ]}
                        onChange={setPeriod}
                      />
                      <input
                        value={limit}
                        inputMode="decimal"
                        placeholder="5.00"
                        aria-label={vi.models.budgets.limit}
                        onChange={(e) => {
                          setLimit(e.target.value);
                          setFormError(null);
                        }}
                      />
                      <button type="submit" className="primary small" disabled={savingBudget}>
                        {vi.models.dashboard.saveQuota}
                      </button>
                      <button
                        type="button"
                        className="ghost small"
                        disabled={savingBudget}
                        onClick={() => {
                          setAddingFor(null);
                          setFormError(null);
                        }}
                      >
                        {vi.models.cancel}
                      </button>
                    </form>
                  ) : null}
                  {isAdding && formError ? (
                    <p className="error-text pd-inline-msg" role="alert">
                      <ShieldAlert size={12} aria-hidden="true" />
                      <span>{formError}</span>
                    </p>
                  ) : null}
                </div>
              </article>
            );
          })}
        </div>
      )}

      <footer className="pd-footer">
        <p className="muted">{vi.models.budgets.overBudget}</p>
      </footer>
    </section>
  );
}

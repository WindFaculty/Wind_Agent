import {
  Activity,
  AlertTriangle,
  ArrowLeft,
  Check,
  ChevronRight,
  Clock,
  Coins,
  Cpu,
  Gauge,
  HardDrive,
  KeyRound,
  Plus,
  RefreshCw,
  Search,
  ShieldAlert,
  Trash2,
  Zap,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Select } from "../../ui/Select";
import type {
  ApiCallLogEntry,
  Budget,
  BudgetPeriod,
  BudgetScope,
  BudgetStatus,
  CredentialStatus,
  HealthState,
  ModelCatalogEntry,
  ModelRateLimit,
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
import { ProviderApiLog } from "./ProviderApiLog";
import { ProviderLogo } from "./ProviderLogo";
import {
  CODEX_ID,
  codexLimitText,
  effectiveProviderHealth,
  isSearchProvider,
  normalizeProtocols,
  providerHealth,
} from "./providers";
import { formatTokenCount, formatUsd } from "./usage";

const RANGES = [1, 7, 30] as const;
const DEFAULT_VISIBLE_RL = 6;
const SCOPE_TOTAL_VALUE = "__total__";

function CodexQuota() {
  const [loading, setLoading] = useState(false);
  const [summary, setSummary] = useState<string | null>(null);
  const [windows, setWindows] = useState<{ label: string; remaining: number }[]>([]);

  async function refresh() {
    setLoading(true);
    try {
      const result = await activeHost().call("providers/test", { provider_id: CODEX_ID });
      const limits = result.ok ? result.codex_limits ?? [] : [];
      setSummary(limits.length ? null : codexLimitText(result));
      setWindows(limits.map((limit) => ({
        label: codexLimitText({ ok: true, codex_limits: [limit] }),
        remaining: Math.max(0, 100 - limit.used_percent),
      })));
    } catch {
      setWindows([]);
      setSummary(vi.models.codex.checkFailed);
    } finally {
      setLoading(false);
    }
  }

  return (
    <div className="pd-section-card pd-quota-section" data-testid="codex-quota-section">
      <div className="pd-quota-head">
        <span className="pd-quota-heading">{vi.models.codex.quota}</span>
        <button type="button" className="ghost small" disabled={loading} onClick={() => void refresh()}>
          <RefreshCw size={12} className={loading ? "is-spinning" : undefined} aria-hidden="true" />
          {vi.models.codex.check}
        </button>
      </div>
      <div className="pd-quota-list" aria-live="polite">
        {summary && <p className="pd-quota-empty">{summary}</p>}
        {windows.map(({ label, remaining }) => (
          <div key={label}>
            <p className="pd-quota-empty">{label}</p>
            <div className="pd-progress-track" aria-hidden="true">
              <span
                className={`pd-progress-fill pd-fill-${remaining <= 10 ? "danger" : remaining <= 25 ? "warn" : "ok"}`}
                style={{ width: `${remaining}%` }}
              />
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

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

export interface ProviderRateLimitOverview {
  trackedModels: number;
  readyModels: number;
  coolingModels: number;
  exhaustedModels: number;
  modelsWithCeiling: number;
  rpmUsed: number;
  tpmUsed: number;
  rpdUsed: number;
  earliestResetAtMs?: number;
  providers: {
    id: string;
    name: string;
    count: number;
    cooling: number;
    exhausted: number;
  }[];
  hotModels: {
    providerId: string;
    providerName: string;
    model: ModelCatalogEntry;
    statusTone: "ok" | "warn" | "danger";
    statusLabel: string;
  }[];
}

export interface ProviderDashboardOverviewData {
  spend: number;
  inputTokens: number;
  outputTokens: number;
  cacheTokens: number;
  reasoningTokens: number;
  totalTokens: number;
  calls: number;
  activeProviders: number;
  readyProviders: number;
  configuredProviders: number;
  localProviders: number;
  missingKeyProviders: number;
  attentionProviders: number;
  totalProviders: number;
  totalModels: number;
  enabledModels: number;
  freeModels: number;
  enabledPercent: number;
  usageLeaders: ProviderDashboardCardData[];
  rateLimit: ProviderRateLimitOverview;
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

export function buildProviderDashboardOverview(
  cards: readonly ProviderDashboardCardData[],
  now = Date.now(),
): ProviderDashboardOverviewData {
  let spend = 0;
  let inputTokens = 0;
  let outputTokens = 0;
  let cacheTokens = 0;
  let reasoningTokens = 0;
  let calls = 0;
  let activeProviders = 0;
  let readyProviders = 0;
  let configuredProviders = 0;
  let localProviders = 0;
  let missingKeyProviders = 0;
  let attentionProviders = 0;
  let totalModels = 0;
  let enabledModels = 0;
  let freeModels = 0;

  let trackedModels = 0;
  let readyModels = 0;
  let coolingModels = 0;
  let exhaustedModels = 0;
  let modelsWithCeiling = 0;
  let rpmUsed = 0;
  let tpmUsed = 0;
  let rpdUsed = 0;
  let earliestResetAtMs: number | undefined;
  const rlProviders: ProviderRateLimitOverview["providers"] = [];
  const hotCandidates: {
    score: number;
    item: ProviderRateLimitOverview["hotModels"][number];
  }[] = [];

  for (const card of cards) {
    spend += card.costUsd;
    inputTokens += card.inputTokens;
    outputTokens += card.outputTokens;
    cacheTokens += card.cacheTokens;
    reasoningTokens += card.reasoningTokens;
    calls += card.calls;
    if (card.calls > 0 || card.totalTokens > 0 || card.costUsd > 0) activeProviders += 1;
    if (card.ready) readyProviders += 1;
    if (card.noAuth) {
      localProviders += 1;
    } else if (card.hasKey) {
      configuredProviders += 1;
    } else {
      missingKeyProviders += 1;
    }
    if (card.health === "open" || card.health === "degraded") attentionProviders += 1;

    totalModels += card.totalModels;
    enabledModels += card.enabledModels;
    freeModels += card.freeModels;

    if (card.provider.id !== CODEX_ID && card.rateLimitModels.length > 0) {
      let provCooling = 0;
      let provExhausted = 0;
      for (const model of card.rateLimitModels) {
        const rl = model.rate_limit!;
        trackedModels += 1;
        const rpm = Number(rl.rpm_used);
        const tpm = Number(rl.tpm_used);
        const rpd = Number(rl.rpd_used);
        rpmUsed += rpm;
        tpmUsed += tpm;
        rpdUsed += rpd;
        if (rl.rpm_limit !== undefined || rl.tpm_limit !== undefined || rl.rpd_limit !== undefined) {
          modelsWithCeiling += 1;
        }
        if (rl.rpd_reset_at_ms !== undefined) {
          const resetMs = Number(rl.rpd_reset_at_ms);
          if (Number.isFinite(resetMs) && (earliestResetAtMs === undefined || resetMs < earliestResetAtMs)) {
            earliestResetAtMs = resetMs;
          }
        }
        const cooldownSecs =
          rl.cooldown_until_ms !== undefined && Number(rl.cooldown_until_ms) > now
            ? Math.ceil((Number(rl.cooldown_until_ms) - now) / 1000)
            : 0;
        let statusTone: "ok" | "warn" | "danger" = "ok";
        let statusLabel: string = vi.models.rateLimits.ready;
        if (rl.daily_exhausted) {
          exhaustedModels += 1;
          provExhausted += 1;
          statusTone = "danger";
          statusLabel = vi.models.rateLimits.dailyExhausted;
        } else if (cooldownSecs > 0) {
          coolingModels += 1;
          provCooling += 1;
          statusTone = "warn";
          statusLabel = vi.models.rateLimits.coolingDown(cooldownSecs);
        } else {
          readyModels += 1;
        }

        if (rl.daily_exhausted || cooldownSecs > 0 || rpm > 0 || tpm > 0 || rpd > 0) {
          hotCandidates.push({
            score: rateLimitSortScore(rl),
            item: {
              providerId: card.provider.id,
              providerName: card.provider.name,
              model,
              statusTone,
              statusLabel,
            },
          });
        }
      }
      rlProviders.push({
        id: card.provider.id,
        name: card.provider.name,
        count: card.rateLimitModels.length,
        cooling: provCooling,
        exhausted: provExhausted,
      });
    }
  }

  const usageLeaders = cards
    .filter((c) => c.calls > 0 || c.totalTokens > 0 || c.costUsd > 0)
    .sort((a, b) => (b.totalTokens - a.totalTokens) || (b.costUsd - a.costUsd) || (b.calls - a.calls));

  hotCandidates.sort((a, b) => b.score - a.score);

  return {
    spend,
    inputTokens,
    outputTokens,
    cacheTokens,
    reasoningTokens,
    totalTokens: inputTokens + outputTokens,
    calls,
    activeProviders,
    readyProviders,
    configuredProviders,
    localProviders,
    missingKeyProviders,
    attentionProviders,
    totalProviders: cards.length,
    totalModels,
    enabledModels,
    freeModels,
    enabledPercent: totalModels > 0 ? Math.round((enabledModels / totalModels) * 100) : 0,
    usageLeaders,
    rateLimit: {
      trackedModels,
      readyModels,
      coolingModels,
      exhaustedModels,
      modelsWithCeiling,
      rpmUsed,
      tpmUsed,
      rpdUsed,
      ...(earliestResetAtMs === undefined ? {} : { earliestResetAtMs }),
      providers: rlProviders,
      hotModels: hotCandidates.slice(0, 4).map((entry) => entry.item),
    },
  };
}

function QuotaProgressItem({
  status,
  busy,
  onRemove,
  showScope = false,
  providerNames,
}: {
  status: BudgetStatus;
  busy: boolean;
  onRemove: (id: string) => void;
  showScope?: boolean;
  providerNames?: ReadonlyMap<string, string>;
}) {
  const pct = budgetUsagePercent(status);
  const stateCls = budgetStateClass(status.state);
  const reserved = Number(status.reserved_usd);
  const periodTitle =
    status.period === "day" ? vi.models.dashboard.periodDay : vi.models.dashboard.periodMonth;
  const displayProvider =
    status.provider_id === undefined
      ? undefined
      : (providerNames?.get(status.provider_id) ?? status.provider_id);
  const title = showScope
    ? budgetLabel({
        scope: status.scope,
        period: status.period,
        ...(displayProvider === undefined ? {} : { provider_id: displayProvider }),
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
  callsOverride,
  probeHealth,
}: {
  providers: ProviderInfo[];
  credentials: CredentialStatus[];
  models: ModelCatalogEntry[];
  selectedProviderId: string | null;
  onSelectProvider: (id: string | null) => void;
  budgetsOverride?: readonly BudgetStatus[];
  callsOverride?: readonly ApiCallLogEntry[];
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
  const [addingBudget, setAddingBudget] = useState(false);
  const [budgetTarget, setBudgetTarget] = useState<string>(SCOPE_TOTAL_VALUE);
  const [period, setPeriod] = useState<BudgetPeriod>("day");
  const [limit, setLimit] = useState("");
  const [formError, setFormError] = useState<string | null>(null);
  const [savingBudget, setSavingBudget] = useState(false);
  const [expandedRl, setExpandedRl] = useState<Record<string, boolean>>({});
  const [rlQuery, setRlQuery] = useState("");
  const [apiCalls, setApiCalls] = useState<ApiCallLogEntry[]>([]);
  const [apiCallsTotal, setApiCallsTotal] = useState(0);
  const [apiCallsErrors, setApiCallsErrors] = useState(0);
  const [apiCallsLoading, setApiCallsLoading] = useState(false);
  const [apiCallsError, setApiCallsError] = useState<string | null>(null);
  const [onlyErrorsCalls, setOnlyErrorsCalls] = useState(false);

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

  const selectedCard = useMemo(
    () => (selectedProviderId ? (cards.find((c) => c.provider.id === selectedProviderId) ?? null) : null),
    [cards, selectedProviderId],
  );

  const activeProviderKey = selectedCard?.provider.id ?? null;

  const loadCalls = useCallback(async () => {
    if (callsOverride !== undefined) return;
    setApiCallsLoading(true);
    setApiCallsError(null);
    const to = Date.now();
    const from = to - days * 24 * 60 * 60 * 1000;
    try {
      const result = await activeHost().call("usage/calls", {
        from,
        to,
        ...(activeProviderKey === null ? {} : { provider_id: activeProviderKey }),
        only_errors: onlyErrorsCalls,
        limit: 100,
      });
      setApiCalls(result.calls);
      setApiCallsTotal(Number(result.total));
      setApiCallsErrors(Number(result.error_count));
    } catch {
      setApiCallsError(vi.models.dashboard.callLog.loadFailed);
    } finally {
      setApiCallsLoading(false);
    }
  }, [days, activeProviderKey, onlyErrorsCalls, callsOverride]);

  useEffect(() => {
    void loadCalls();
  }, [loadCalls, usageRevision]);

  const effectiveCalls = useMemo(() => {
    if (callsOverride === undefined) {
      return {
        calls: apiCalls,
        total: apiCallsTotal,
        errorCount: apiCallsErrors,
      };
    }
    const scoped =
      activeProviderKey === null
        ? callsOverride
        : callsOverride.filter((entry) => entry.provider_id === activeProviderKey);
    const errorCount = scoped.filter((entry) => !entry.ok).length;
    const filtered = onlyErrorsCalls ? scoped.filter((entry) => !entry.ok) : scoped;
    return {
      calls: filtered,
      total: scoped.length,
      errorCount,
    };
  }, [callsOverride, apiCalls, apiCallsTotal, apiCallsErrors, activeProviderKey, onlyErrorsCalls]);

  const modelNames = useMemo(
    () => new Map(models.map((model) => [`${model.provider_id}::${model.model_id}`, model.display_name])),
    [models],
  );

  const hasActiveRateLimitWindow = useMemo(
    () =>
      models.some(
        (m) =>
          m.rate_limit !== undefined &&
          (Number(m.rate_limit.rpm_used) > 0 ||
            (m.rate_limit.cooldown_until_ms !== undefined &&
              Number(m.rate_limit.cooldown_until_ms) > Date.now())),
      ),
    [models],
  );

  useEffect(() => {
    if (!hasActiveRateLimitWindow) return;
    let cancelled = false;
    const timer = setInterval(() => {
      void activeHost()
        .call("models/list", {})
        .then((result) => {
          if (!cancelled) useCatalogStore.getState().setModels(result.models);
        })
        .catch(() => {});
    }, 5_000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [hasActiveRateLimitWindow]);

  useEffect(() => {
    setAddingBudget(false);
    setFormError(null);
    setLimit("");
    setRlQuery("");
  }, [activeProviderKey]);

  const providerNames = useMemo(
    () => new Map(cards.map((card) => [card.provider.id, card.provider.name])),
    [cards],
  );

  const orderedAllBudgets = useMemo(
    () => [
      ...statuses.filter((b) => b.scope !== "provider"),
      ...statuses.filter((b) => b.scope === "provider"),
    ],
    [statuses],
  );

  const warnings = useMemo(() => budgetWarnings(statuses), [statuses]);

  const now = Date.now();
  const overview = useMemo(() => buildProviderDashboardOverview(cards, now), [cards, now]);

  const scopeSelectOptions = useMemo(
    () => [
      { value: SCOPE_TOTAL_VALUE, label: vi.models.dashboard.scopeTotal },
      ...cards
        .filter((c) => c.provider.id !== CODEX_ID)
        .map((c) => ({ value: c.provider.id, label: c.provider.name })),
    ],
    [cards],
  );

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

  async function submitQuota(fixedProviderId?: string) {
    const scope: BudgetScope =
      fixedProviderId !== undefined || budgetTarget !== SCOPE_TOTAL_VALUE ? "provider" : "total";
    const providerId =
      fixedProviderId ?? (budgetTarget === SCOPE_TOTAL_VALUE ? "" : budgetTarget);
    const values = { scope, providerId, period, limit };
    const err = validateBudgetForm(values);
    if (err !== null) {
      setFormError(budgetFormErrorLabel(err));
      return;
    }
    const ok = await mutateBudgets((existing) => [...existing, budgetFromForm(values, existing)]);
    if (ok) {
      setAddingBudget(false);
      setLimit("");
      setFormError(null);
    }
  }

  async function removeBudget(id: string) {
    await mutateBudgets((existing) => existing.filter((b) => b.id !== id));
  }

  const rangeText = days === 1 ? vi.models.dashboard.today : vi.usage.range(days);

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
            disabled={loading || apiCallsLoading}
            onClick={() => {
              void loadData();
              void loadCalls();
            }}
          >
            <RefreshCw size={14} className={loading || apiCallsLoading ? "is-spinning" : undefined} aria-hidden="true" />
          </button>
        </div>
      </header>

      {error ? <p className="error-text pd-inline-msg" role="alert">{error}</p> : null}

      {cards.length === 0 ? (
        <p className="muted pd-empty">{vi.models.dashboard.emptyProviders}</p>
      ) : selectedCard === null ? (
        <div className="pd-overview" data-testid="provider-dashboard-overview">
          <div className="pd-kpis" data-testid="provider-dashboard-kpis">
            <div className="pd-kpi">
              <span className="pd-kpi-label">
                <Coins size={13} aria-hidden="true" />
                <span>{vi.models.dashboard.totalSpend}</span>
              </span>
              <strong className="pd-kpi-value">{formatUsd(String(overview.spend))}</strong>
              {warnings.length > 0 ? (
                <span className="pd-kpi-sub pd-kpi-warn">
                  <AlertTriangle size={12} aria-hidden="true" />
                  <span>{vi.status.budgetWarning(warnings.length)}</span>
                </span>
              ) : (
                <span className="pd-kpi-sub">{rangeText}</span>
              )}
            </div>

            <div className="pd-kpi">
              <span className="pd-kpi-label">
                <Zap size={13} aria-hidden="true" />
                <span>{vi.models.dashboard.totalTokens}</span>
              </span>
              <strong className="pd-kpi-value">{formatTokenCount(overview.totalTokens)}</strong>
              <span className="pd-kpi-sub">
                {vi.models.dashboard.tokenBreakdown(
                  formatTokenCount(overview.inputTokens),
                  formatTokenCount(overview.outputTokens),
                )}
              </span>
            </div>

            <div className="pd-kpi">
              <span className="pd-kpi-label">
                <Activity size={13} aria-hidden="true" />
                <span>{vi.models.dashboard.totalCalls}</span>
              </span>
              <strong className="pd-kpi-value">{overview.calls.toLocaleString("vi-VN")}</strong>
              <span className="pd-kpi-sub">
                {overview.activeProviders > 0
                  ? vi.models.dashboard.activeProvidersCount(overview.activeProviders, overview.totalProviders)
                  : vi.models.dashboard.callsCount(0)}
              </span>
            </div>

            <div className="pd-kpi">
              <span className="pd-kpi-label">
                <Cpu size={13} aria-hidden="true" />
                <span>{vi.models.dashboard.readyProviders}</span>
              </span>
              <strong className="pd-kpi-value">
                {vi.models.dashboard.readyValue(overview.readyProviders, overview.totalProviders)}
              </strong>
              <span className="pd-kpi-sub">
                {vi.models.dashboard.enabledModelsSub(overview.enabledModels, overview.totalModels)}
              </span>
            </div>
          </div>

          {overview.cacheTokens > 0 || overview.reasoningTokens > 0 ? (
            <div className="pd-extra-tokens">
              {overview.cacheTokens > 0 ? (
                <span>{vi.models.dashboard.cacheTokens(formatTokenCount(overview.cacheTokens))}</span>
              ) : null}
              {overview.reasoningTokens > 0 ? (
                <span>{vi.models.dashboard.reasoningTokens(formatTokenCount(overview.reasoningTokens))}</span>
              ) : null}
            </div>
          ) : null}

          <div className="pd-section-card pd-overview-status" data-testid="provider-overview-status">
            <div className="pd-section-head">
              <span className="pd-quota-heading">{vi.models.dashboard.overviewStatusTitle}</span>
              <span className="pd-section-meta">
                {vi.models.dashboard.enabledModelsSub(overview.enabledModels, overview.totalModels)}
              </span>
            </div>

            <div className="pd-status-summary">
              <div className="pd-status-chips">
                <span className="pd-stat-chip pd-stat-ok">
                  <Check size={12} aria-hidden="true" />
                  <span>{vi.models.dashboard.statusReady}</span>
                  <strong>{overview.readyProviders}</strong>
                </span>
                <span className="pd-stat-chip">
                  <KeyRound size={12} aria-hidden="true" />
                  <span>{vi.models.dashboard.statusConfigured}</span>
                  <strong>{overview.configuredProviders}</strong>
                </span>
                {overview.localProviders > 0 ? (
                  <span className="pd-stat-chip pd-stat-accent">
                    <HardDrive size={12} aria-hidden="true" />
                    <span>{vi.models.dashboard.statusLocal}</span>
                    <strong>{overview.localProviders}</strong>
                  </span>
                ) : null}
                <span className="pd-stat-chip">
                  <span>{vi.models.dashboard.statusMissingKey}</span>
                  <strong>{overview.missingKeyProviders}</strong>
                </span>
                {overview.attentionProviders > 0 ? (
                  <span className="pd-stat-chip pd-stat-warn">
                    <AlertTriangle size={12} aria-hidden="true" />
                    <span>{vi.models.dashboard.statusAttention}</span>
                    <strong>{overview.attentionProviders}</strong>
                  </span>
                ) : null}
              </div>

              <div className="pd-models-bar">
                <div className="pd-models-bar-head">
                  <span>
                    {vi.models.dashboard.modelsSummaryLabel}:{" "}
                    <strong>{vi.models.dashboard.modelsEnabled(overview.enabledModels, overview.totalModels)}</strong>
                    {overview.freeModels > 0 ? (
                      <> · {vi.models.dashboard.freeModels(overview.freeModels)}</>
                    ) : null}
                  </span>
                  <span className="pd-models-bar-pct">{overview.enabledPercent}%</span>
                </div>
                <div
                  className="pd-progress-track"
                  role="progressbar"
                  aria-valuenow={overview.enabledPercent}
                  aria-valuemin={0}
                  aria-valuemax={100}
                >
                  <span className="pd-progress-fill pd-fill-accent" style={{ width: `${overview.enabledPercent}%` }} />
                </div>
              </div>
            </div>

            {overview.usageLeaders.length > 0 ? (
              <div className="pd-usage-leaders" data-testid="provider-usage-leaders">
                <span className="pd-sub-heading">{vi.models.dashboard.usageDistributionTitle}</span>
                <div className="pd-leader-list">
                  {overview.usageLeaders.map((card) => (
                    <button
                      key={card.provider.id}
                      type="button"
                      className="pd-leader-row"
                      onClick={() => onSelectProvider(card.provider.id)}
                    >
                      <span className="pd-leader-id">
                        <ProviderLogo id={card.provider.id} />
                        <strong>{card.provider.name}</strong>
                      </span>
                      <span className="pd-progress-track pd-leader-track" aria-hidden="true">
                        <span
                          className="pd-progress-fill pd-fill-accent"
                          style={{ width: `${Math.max(card.usageSharePercent, 3)}%` }}
                        />
                      </span>
                      <span className="pd-leader-stats">
                        <span>{formatTokenCount(card.totalTokens)}</span>
                        <span>{card.provider.id === CODEX_ID ? "ChatGPT" : card.costText}</span>
                        <span className="pd-leader-pct">{card.usageSharePercent}%</span>
                      </span>
                      <ChevronRight size={14} className="pd-leader-chevron" aria-hidden="true" />
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <p className="pd-overview-hint">
                {vi.models.dashboard.noUsageYet} {vi.models.dashboard.overviewSelectHint}
              </p>
            )}
          </div>

          {overview.rateLimit.trackedModels > 0 ? (
            <div className="pd-section-card pd-overview-rl" data-testid="provider-overview-ratelimits">
              <div className="pd-rl-head">
                <span className="pd-quota-heading">{vi.models.dashboard.overviewRateLimitTitle}</span>
                <div className="pd-rl-head-meta">
                  <span className="pd-rl-tier">
                    {vi.models.dashboard.trackedModelsCount(overview.rateLimit.trackedModels)}
                  </span>
                  {overview.rateLimit.earliestResetAtMs !== undefined ? (
                    <span className="pd-rl-reset">
                      <Clock size={11} aria-hidden="true" />
                      <span>{vi.models.rateLimits.resetAt(formatResetClock(overview.rateLimit.earliestResetAtMs))}</span>
                    </span>
                  ) : null}
                </div>
              </div>

              <div className="pd-overview-rl-grid">
                <div className="pd-metric">
                  <span className="pd-metric-label">{vi.models.rateLimits.rpm}</span>
                  <strong>{overview.rateLimit.rpmUsed.toLocaleString("vi-VN")}</strong>
                  <span className="pd-metric-sub">
                    {vi.models.dashboard.rlUsedTotal(overview.rateLimit.rpmUsed.toLocaleString("vi-VN"))}
                  </span>
                </div>
                <div className="pd-metric">
                  <span className="pd-metric-label">{vi.models.rateLimits.tpm}</span>
                  <strong>{formatTokenCount(overview.rateLimit.tpmUsed)}</strong>
                  <span className="pd-metric-sub">
                    {vi.models.dashboard.rlUsedTotal(formatTokenCount(overview.rateLimit.tpmUsed))}
                  </span>
                </div>
                <div className="pd-metric">
                  <span className="pd-metric-label">{vi.models.rateLimits.rpd}</span>
                  <strong>{overview.rateLimit.rpdUsed.toLocaleString("vi-VN")}</strong>
                  <span className="pd-metric-sub">
                    {overview.rateLimit.modelsWithCeiling > 0
                      ? vi.models.dashboard.rlWithCeiling(overview.rateLimit.modelsWithCeiling)
                      : vi.models.rateLimits.sourceLiveOnly}
                  </span>
                </div>
              </div>

              {overview.rateLimit.hotModels.length > 0 ? (
                <div className="pd-hot-rl-list">
                  {overview.rateLimit.hotModels.map(({ providerId, providerName, model, statusTone, statusLabel }) => {
                    const rl = model.rate_limit!;
                    return (
                      <button
                        key={modelRefKey(model)}
                        type="button"
                        className={`pd-hot-rl-row pd-rl-${statusTone}`}
                        onClick={() => onSelectProvider(providerId)}
                      >
                        <strong className="pd-hot-rl-name" title={model.model_id}>{model.display_name}</strong>
                        <span className="pd-rl-source">{providerName}</span>
                        <span className={`pd-state-pill pd-pill-${statusTone}`}>{statusLabel}</span>
                        <span className="pd-hot-rl-nums">
                          {vi.models.rateLimits.compactRpm(
                            Number(rl.rpm_used),
                            rl.rpm_limit === undefined ? undefined : Number(rl.rpm_limit),
                          )}
                          {" · "}
                          {vi.models.rateLimits.compactRpd(
                            Number(rl.rpd_used),
                            rl.rpd_limit === undefined ? undefined : Number(rl.rpd_limit),
                          )}
                        </span>
                        <ChevronRight size={13} aria-hidden="true" />
                      </button>
                    );
                  })}
                </div>
              ) : null}

              <div className="pd-overview-rl-foot">
                <div className="pd-status-chips">
                  <span className="pd-state-pill pd-pill-ok">
                    {vi.models.dashboard.rlSummaryReady(overview.rateLimit.readyModels)}
                  </span>
                  {overview.rateLimit.coolingModels > 0 ? (
                    <span className="pd-state-pill pd-pill-warn">
                      {vi.models.dashboard.rlSummaryCooling(overview.rateLimit.coolingModels)}
                    </span>
                  ) : null}
                  {overview.rateLimit.exhaustedModels > 0 ? (
                    <span className="pd-state-pill pd-pill-danger">
                      {vi.models.dashboard.rlSummaryExhausted(overview.rateLimit.exhaustedModels)}
                    </span>
                  ) : null}
                </div>
                <div className="pd-overview-rl-links">
                  {overview.rateLimit.providers.map((item) => (
                    <button
                      key={item.id}
                      type="button"
                      className="ghost small pd-jump-btn"
                      onClick={() => onSelectProvider(item.id)}
                    >
                      <span>{vi.models.dashboard.rlOpenProvider(item.name, item.count)}</span>
                      <ChevronRight size={13} aria-hidden="true" />
                    </button>
                  ))}
                </div>
              </div>
            </div>
          ) : null}

          <div className="pd-section-card pd-quota-section" data-testid="provider-all-quotas">
            <div className="pd-quota-head">
              <span className="pd-quota-heading">{vi.models.dashboard.allQuotasTitle}</span>
              {!addingBudget ? (
                <button
                  type="button"
                  className="ghost small pd-quota-add-btn"
                  data-testid="provider-add-global-quota"
                  onClick={() => {
                    setAddingBudget(true);
                    setBudgetTarget(SCOPE_TOTAL_VALUE);
                    setPeriod("day");
                    setLimit("");
                    setFormError(null);
                  }}
                >
                  <Plus size={12} aria-hidden="true" />
                  <span>
                    {orderedAllBudgets.length > 0
                      ? vi.models.dashboard.addQuota
                      : vi.models.dashboard.setQuota}
                  </span>
                </button>
              ) : null}
            </div>

            {orderedAllBudgets.length === 0 && !addingBudget ? (
              <p className="pd-quota-empty">{vi.models.dashboard.noQuota}</p>
            ) : null}

            {orderedAllBudgets.length > 0 ? (
              <div className="pd-quota-list">
                {orderedAllBudgets.map((status) => (
                  <QuotaProgressItem
                    key={status.id}
                    status={status}
                    busy={savingBudget}
                    onRemove={(id) => void removeBudget(id)}
                    showScope
                    providerNames={providerNames}
                  />
                ))}
              </div>
            ) : null}

            {addingBudget ? (
              <form
                className="pd-quota-form"
                data-testid="provider-quota-form"
                onSubmit={(event) => {
                  event.preventDefault();
                  void submitQuota();
                }}
              >
                <Select<string>
                  size="sm"
                  aria-label={vi.models.budgets.scope}
                  value={budgetTarget}
                  options={scopeSelectOptions}
                  onChange={setBudgetTarget}
                />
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
                    setAddingBudget(false);
                    setFormError(null);
                  }}
                >
                  {vi.models.cancel}
                </button>
              </form>
            ) : null}
            {addingBudget && formError ? (
              <p className="error-text pd-inline-msg" role="alert">
                <ShieldAlert size={12} aria-hidden="true" />
                <span>{formError}</span>
              </p>
            ) : null}
          </div>
        </div>
      ) : (() => {
        const card = selectedCard;
        const codex = card.provider.id === CODEX_ID;
        const KeyIcon = card.noAuth ? HardDrive : card.hasKey ? Check : KeyRound;
        const coolingDown = card.health === "open" && card.retryAtMs !== undefined && card.retryAtMs > now;
        const cardWarnings = budgetWarnings(card.budgets);

        return (
          <article
            className="pd-detail"
            data-testid="provider-dashboard-detail"
            data-provider-id={card.provider.id}
          >
            <div className="pd-detail-head">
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
                  {codex
                    ? (card.hasKey ? vi.models.codex.signedIn : vi.models.codex.signedOut)
                    : card.noAuth
                      ? vi.models.authKinds.none
                      : card.hasKey
                        ? vi.models.keyPresent
                        : vi.models.keyMissing}
                </span>
                <button
                  type="button"
                  className="ghost small pd-back-btn"
                  data-testid="provider-detail-back"
                  onClick={() => onSelectProvider(null)}
                >
                  <ArrowLeft size={12} aria-hidden="true" />
                  <span>{vi.models.dashboard.backToOverview}</span>
                </button>
              </div>
            </div>

            <div className="pd-kpis" data-testid="provider-dashboard-kpis">
              <div className="pd-kpi">
                <span className="pd-kpi-label">
                  <Coins size={13} aria-hidden="true" />
                  <span>{codex ? vi.models.codex.quota : vi.models.dashboard.spendLabel}</span>
                </span>
                <strong className="pd-kpi-value">{codex ? "ChatGPT" : card.costText}</strong>
                {cardWarnings.length > 0 ? (
                  <span className="pd-kpi-sub pd-kpi-warn">
                    <AlertTriangle size={12} aria-hidden="true" />
                    <span>{vi.status.budgetWarning(cardWarnings.length)}</span>
                  </span>
                ) : (
                  <span className="pd-kpi-sub">{rangeText}</span>
                )}
              </div>

              <div className="pd-kpi">
                <span className="pd-kpi-label">
                  <Zap size={13} aria-hidden="true" />
                  <span>{vi.models.dashboard.tokensLabel}</span>
                </span>
                <strong className="pd-kpi-value">{formatTokenCount(card.totalTokens)}</strong>
                <span className="pd-kpi-sub">
                  {vi.models.dashboard.tokenBreakdown(
                    formatTokenCount(card.inputTokens),
                    formatTokenCount(card.outputTokens),
                  )}
                </span>
              </div>

              <div className="pd-kpi">
                <span className="pd-kpi-label">
                  <Activity size={13} aria-hidden="true" />
                  <span>{vi.models.dashboard.totalCalls}</span>
                </span>
                <strong className="pd-kpi-value">{card.calls.toLocaleString("vi-VN")}</strong>
                <span className="pd-kpi-sub">
                  {card.calls > 0
                    ? vi.models.dashboard.usageShare(card.usageSharePercent)
                    : vi.models.dashboard.callsCount(0)}
                </span>
              </div>

              <div className="pd-kpi">
                <span className="pd-kpi-label">
                  <Cpu size={13} aria-hidden="true" />
                  <span>{vi.models.dashboard.modelsLabel}</span>
                </span>
                <strong className="pd-kpi-value">
                  {vi.models.dashboard.modelsEnabled(card.enabledModels, card.totalModels)}
                </strong>
                <span className="pd-kpi-sub">
                  {card.freeModels > 0
                    ? vi.models.dashboard.freeModels(card.freeModels)
                    : vi.models.modelCount(card.totalModels)}
                </span>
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

            {!codex && card.rateLimitModels.length > 0 ? (() => {
              const firstRl = card.rateLimitModels[0]!.rate_limit!;
              const detectedTier = card.rateLimitModels.find((m) => m.rate_limit?.tier)?.rate_limit?.tier;
              const needle = rlQuery.trim().toLowerCase();
              const filteredRl = needle
                ? card.rateLimitModels.filter(
                    (m) =>
                      m.display_name.toLowerCase().includes(needle) ||
                      m.model_id.toLowerCase().includes(needle),
                  )
                : card.rateLimitModels;
              const isExpanded = expandedRl[card.provider.id] === true || needle.length > 0;
              const visibleRl = isExpanded ? filteredRl : filteredRl.slice(0, DEFAULT_VISIBLE_RL);
              const hiddenCount = filteredRl.length - visibleRl.length;

              return (
                <div className="pd-section-card pd-ratelimit-section" data-testid="provider-ratelimit-section">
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

                  {card.rateLimitModels.length > DEFAULT_VISIBLE_RL ? (
                    <label className="pd-rl-search">
                      <Search size={13} aria-hidden="true" />
                      <input
                        type="search"
                        value={rlQuery}
                        placeholder={vi.models.dashboard.rlSearchPlaceholder}
                        aria-label={vi.models.dashboard.rlSearchPlaceholder}
                        onChange={(e) => setRlQuery(e.target.value)}
                      />
                    </label>
                  ) : null}

                  {visibleRl.length === 0 ? (
                    <p className="pd-quota-empty">{vi.models.dashboard.rlNoMatch}</p>
                  ) : (
                    <div className="pd-rl-list">
                      {visibleRl.map((model) => {
                        const rl = model.rate_limit!;
                        const rowKey = modelRefKey(model);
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
                            : rl.source === "observed"
                              ? vi.models.rateLimits.sourceObserved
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
                          </div>
                        );
                      })}
                    </div>
                  )}

                  {needle.length === 0 && filteredRl.length > DEFAULT_VISIBLE_RL ? (
                    <button
                      type="button"
                      className="ghost small pd-rl-more"
                      onClick={() =>
                        setExpandedRl((prev) => ({
                          ...prev,
                          [card.provider.id]: !(prev[card.provider.id] === true),
                        }))
                      }
                    >
                      {expandedRl[card.provider.id] === true
                        ? vi.models.rateLimits.showLess
                        : vi.models.rateLimits.showMore(hiddenCount)}
                    </button>
                  ) : null}
                  <p className="pd-rl-hint">{vi.models.rateLimits.hint}</p>
                </div>
              );
            })() : null}

            {codex ? (
              card.hasKey ? (
                <CodexQuota />
              ) : (
                <div className="pd-section-card">
                  <p className="pd-quota-empty">{vi.models.dashboard.codexNotSignedIn}</p>
                </div>
              )
            ) : (
              <div className="pd-section-card pd-quota-section">
                <div className="pd-quota-head">
                  <span className="pd-quota-heading">{vi.models.dashboard.quotaTitle}</span>
                  {!addingBudget ? (
                    <button
                      type="button"
                      className="ghost small pd-quota-add-btn"
                      data-testid="provider-add-quota"
                      onClick={() => {
                        setAddingBudget(true);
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

                {card.budgets.length === 0 && !addingBudget ? (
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

                {addingBudget ? (
                  <form
                    className="pd-quota-form"
                    data-testid="provider-quota-form"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void submitQuota(card.provider.id);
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
                        setAddingBudget(false);
                        setFormError(null);
                      }}
                    >
                      {vi.models.cancel}
                    </button>
                  </form>
                ) : null}
                {addingBudget && formError ? (
                  <p className="error-text pd-inline-msg" role="alert">
                    <ShieldAlert size={12} aria-hidden="true" />
                    <span>{formError}</span>
                  </p>
                ) : null}
              </div>
            )}
          </article>
        );
      })()}

      {cards.length > 0 ? (
        <ProviderApiLog
          calls={effectiveCalls.calls}
          total={effectiveCalls.total}
          errorCount={effectiveCalls.errorCount}
          loading={apiCallsLoading}
          error={apiCallsError}
          showProvider={selectedCard === null}
          providerNames={providerNames}
          modelNames={modelNames}
          onlyErrors={onlyErrorsCalls}
          onOnlyErrorsChange={setOnlyErrorsCalls}
          onSelectProvider={onSelectProvider}
        />
      ) : null}

      <footer className="pd-footer">
        <p className="muted">{vi.models.budgets.overBudget}</p>
      </footer>
    </section>
  );
}

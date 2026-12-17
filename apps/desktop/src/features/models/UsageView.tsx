import {
  Activity,
  AlertTriangle,
  BarChart3,
  CalendarDays,
  Coins,
  Cpu,
  Plus,
  RefreshCw,
  Server,
  ShieldCheck,
  Trash2,
  Wallet,
  Zap,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import type {
  Budget,
  BudgetStatus,
  ProviderInfo,
  UsageGroup,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useBudgetStore } from "../../state/budgetStore";
import { useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import {
  EMPTY_BUDGET_FORM,
  budgetFormErrorLabel,
  budgetFromForm,
  budgetLabel,
  budgetStateClass,
  budgetStateLabel,
  budgetWarnings,
  validateBudgetForm,
  type BudgetFormValues,
} from "./budgets";
import { budgetUsagePercent } from "./ProviderDashboardPanel";
import { ProviderLogo } from "./ProviderLogo";
import { formatTokenCount, formatUsd, usageBarRows, type UsageBarRow } from "./usage";

const RANGES = [7, 30, 90] as const;

function BarsCard({
  title,
  icon,
  rows,
  testId,
  providerNames,
  showProviderLogo = false,
}: {
  title: string;
  icon: ReactNode;
  rows: UsageBarRow[];
  testId: string;
  providerNames?: ReadonlyMap<string, string>;
  showProviderLogo?: boolean;
}) {
  return (
    <section className="panel usage-bars usage-card" data-testid={testId}>
      <header className="usage-card-head">
        <div className="usage-card-title">
          <span className="usage-card-icon" aria-hidden="true">{icon}</span>
          <h3>{title}</h3>
        </div>
        {rows.length > 0 ? (
          <div className="usage-legend" aria-hidden="true">
            <span className="usage-legend-item">
              <i className="usage-dot usage-dot-in" />
              {vi.usage.inputLegend}
            </span>
            <span className="usage-legend-item">
              <i className="usage-dot usage-dot-out" />
              {vi.usage.outputLegend}
            </span>
          </div>
        ) : null}
      </header>
      {rows.length === 0 ? (
        <div className="usage-empty">
          <span className="usage-empty-icon" aria-hidden="true">
            <BarChart3 size={17} />
          </span>
          <p className="muted">{vi.usage.empty}</p>
        </div>
      ) : (
        <ul className="usage-bar-list">
          {rows.map((row) => {
            const label = providerNames?.get(row.key) ?? row.key;
            return (
              <li key={row.key} data-testid="usage-bar-row" data-key={row.key}>
                <span className="usage-bar-key" title={row.key}>
                  {showProviderLogo ? <ProviderLogo id={row.key} /> : null}
                  <span>{label}</span>
                </span>
                <span className="usage-bar-track">
                  <span
                    className="usage-bar usage-bar-input"
                    role="img"
                    aria-label={vi.usage.barLabel(row.key, row.input)}
                  >
                    <span style={{ width: `${row.inputPercent}%` }} />
                  </span>
                  <span
                    className="usage-bar usage-bar-output"
                    role="img"
                    aria-label={vi.usage.barLabel(row.key, row.output)}
                  >
                    <span style={{ width: `${row.outputPercent}%` }} />
                  </span>
                </span>
                <span className="usage-bar-values">
                  {vi.usage.inputShort} {row.input.toLocaleString("vi-VN")} · {vi.usage.outputShort}{" "}
                  {row.output.toLocaleString("vi-VN")}
                </span>
                <span className="usage-cost" data-testid="usage-cost">
                  {formatUsd(row.costUsd)}
                </span>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

export function UsageView({
  providers,
  budgetsOverride,
}: {
  providers: ProviderInfo[];
  budgetsOverride?: readonly BudgetStatus[];
}) {
  const usageRevision = useHostStore((state) => state.usageRevision);
  const storeStatuses = useBudgetStore((state) => state.statuses);
  const statuses = budgetsOverride ?? storeStatuses;
  const loadBudgets = useBudgetStore((state) => state.load);
  const saveSettings = useSettingsStore((state) => state.save);
  const [days, setDays] = useState<(typeof RANGES)[number]>(7);
  const [dayGroups, setDayGroups] = useState<UsageGroup[]>([]);
  const [providerGroups, setProviderGroups] = useState<UsageGroup[]>([]);
  const [modelGroups, setModelGroups] = useState<UsageGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [form, setForm] = useState<BudgetFormValues>(EMPTY_BUDGET_FORM);
  const [formError, setFormError] = useState<string | null>(null);
  const [savingBudget, setSavingBudget] = useState(false);
  const [budgetMessage, setBudgetMessage] = useState<string | null>(null);

  const loadUsage = useCallback(async () => {
    setLoading(true);
    setError(null);
    const to = Date.now();
    const from = to - days * 24 * 60 * 60 * 1000;
    try {
      const [dayResult, providerResult, modelResult] = await Promise.all([
        activeHost().call("usage/summary", { from, to, group_by: "day" }),
        activeHost().call("usage/summary", { from, to, group_by: "provider" }),
        activeHost().call("usage/summary", { from, to, group_by: "model" }),
      ]);
      setDayGroups(dayResult.groups);
      setProviderGroups(providerResult.groups);
      setModelGroups(modelResult.groups);
    } catch {
      setError(vi.usage.loadFailed);
    } finally {
      setLoading(false);
    }
  }, [days]);

  useEffect(() => {
    void loadUsage();
  }, [loadUsage, usageRevision]);

  useEffect(() => {
    try {
      void loadBudgets(activeHost());
    } catch {
      // The runtime host is not ready yet; the next usage update refreshes.
    }
  }, [loadBudgets, usageRevision]);

  const warnings = useMemo(() => budgetWarnings(statuses), [statuses]);
  const providerNames = useMemo(
    () => new Map(providers.map((p) => [p.id, p.name])),
    [providers],
  );

  const summary = useMemo(() => {
    const source = providerGroups.length > 0 ? providerGroups : dayGroups;
    let spend = 0;
    let input = 0;
    let output = 0;
    let cache = 0;
    let reasoning = 0;
    let calls = 0;
    for (const g of source) {
      const c = Number(g.cost_usd);
      if (Number.isFinite(c)) spend += c;
      input += Number(g.input_tokens);
      output += Number(g.output_tokens);
      cache += Number(g.cache_tokens);
      reasoning += Number(g.reasoning_tokens);
      calls += Number(g.calls);
    }
    return { spend, input, output, tokens: input + output, cache, reasoning, calls };
  }, [providerGroups, dayGroups]);

  async function saveBudgets(update: (budgets: Budget[]) => Budget[]) {
    setSavingBudget(true);
    setBudgetMessage(null);
    try {
      await saveSettings(activeHost(), (current) => ({
        ...current,
        budgets: update(current.budgets ?? []),
      }));
      if (useSettingsStore.getState().error === undefined) {
        await loadBudgets(activeHost());
        setForm(EMPTY_BUDGET_FORM);
        setFormError(null);
      } else {
        setBudgetMessage(vi.models.budgets.saveFailed);
      }
    } catch {
      setBudgetMessage(vi.models.budgets.saveFailed);
    } finally {
      setSavingBudget(false);
    }
  }

  async function addBudget() {
    const errorKey = validateBudgetForm(form);
    if (errorKey !== null) {
      setFormError(budgetFormErrorLabel(errorKey));
      return;
    }
    await saveBudgets((existing) => [...existing, budgetFromForm(form, existing)]);
  }

  async function removeBudget(id: string) {
    await saveBudgets((existing) => existing.filter((budget) => budget.id !== id));
  }

  const dayRows = usageBarRows(
    [...dayGroups].sort((left, right) => left.key.localeCompare(right.key)),
  ).rows;
  const providerRows = usageBarRows(
    [...providerGroups].sort((left, right) => left.key.localeCompare(right.key)),
  ).rows;
  const modelRows = usageBarRows(
    [...modelGroups].sort(
      (left, right) =>
        Number(right.input_tokens) +
        Number(right.output_tokens) -
        (Number(left.input_tokens) + Number(left.output_tokens)),
    ),
  ).rows;

  return (
    <section className="usage-view" aria-label={vi.usage.title} data-testid="usage-view">
      <div className="usage-toolbar">
        <div className="segmented usage-ranges" role="group" aria-label={vi.usage.rangeLabel}>
          {RANGES.map((range) => (
            <button
              key={range}
              type="button"
              className={`ghost small${days === range ? " is-active" : ""}`}
              aria-pressed={days === range}
              onClick={() => setDays(range)}
            >
              {vi.usage.range(range)}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="ghost icon-button usage-refresh-btn"
          aria-label={vi.usage.refresh}
          title={vi.usage.refresh}
          disabled={loading}
          onClick={() => {
            void loadUsage();
            try {
              void loadBudgets(activeHost());
            } catch {
              // Ignore when host is not ready.
            }
          }}
        >
          <RefreshCw size={14} aria-hidden="true" />
        </button>
      </div>

      <div className="usage-kpis" data-testid="usage-kpis">
        <div className="usage-kpi">
          <span className="usage-kpi-label">
            <Coins size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.totalSpend}</span>
          </span>
          <strong className="usage-kpi-value">{formatUsd(String(summary.spend))}</strong>
          <span className="usage-kpi-sub">{vi.usage.range(days)}</span>
        </div>

        <div className="usage-kpi">
          <span className="usage-kpi-label">
            <Zap size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.totalTokens}</span>
          </span>
          <strong className="usage-kpi-value">{formatTokenCount(summary.tokens)}</strong>
          <span className="usage-kpi-sub">
            {vi.models.dashboard.tokenBreakdown(
              formatTokenCount(summary.input),
              formatTokenCount(summary.output),
            )}
          </span>
        </div>

        <div className="usage-kpi">
          <span className="usage-kpi-label">
            <Activity size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.totalCalls}</span>
          </span>
          <strong className="usage-kpi-value">{summary.calls.toLocaleString("vi-VN")}</strong>
          <span className="usage-kpi-sub">
            {summary.cache > 0
              ? vi.models.dashboard.cacheTokens(formatTokenCount(summary.cache))
              : vi.models.dashboard.callsCount(summary.calls)}
          </span>
        </div>

        <div className="usage-kpi">
          <span className="usage-kpi-label">
            <Wallet size={13} aria-hidden="true" />
            <span>{vi.usage.activeBudgets}</span>
          </span>
          <strong className="usage-kpi-value">{vi.usage.activeBudgetsCount(statuses.length)}</strong>
          {warnings.length > 0 ? (
            <span className="usage-kpi-sub usage-kpi-warn">
              <AlertTriangle size={12} aria-hidden="true" />
              <span>{vi.status.budgetWarning(warnings.length)}</span>
            </span>
          ) : (
            <span className="usage-kpi-sub">{vi.usage.allOk}</span>
          )}
        </div>
      </div>

      {error ? <p className="error-text usage-inline-alert" role="alert">{error}</p> : null}
      {loading ? <p className="muted usage-inline-alert">{vi.usage.loading}</p> : null}

      <div className="usage-layout">
        <div className="usage-analytics">
          <BarsCard
            title={vi.usage.byDay}
            icon={<CalendarDays size={15} />}
            rows={dayRows}
            testId="usage-bars-day"
          />
          <BarsCard
            title={vi.usage.byProvider}
            icon={<Server size={15} />}
            rows={providerRows}
            testId="usage-bars-provider"
            providerNames={providerNames}
            showProviderLogo
          />
          <BarsCard
            title={vi.usage.byModel}
            icon={<Cpu size={15} />}
            rows={modelRows}
            testId="usage-bars-model"
          />
        </div>

        <section className="panel budgets-panel" data-testid="budgets-panel">
          <header className="budgets-header">
            <h2>
              <Wallet size={17} aria-hidden="true" />
              <span>{vi.models.budgets.title}</span>
            </h2>
            <p>{vi.models.budgets.hint}</p>
          </header>

          {warnings.length > 0 ? (
            <div className="budget-warning-banner" data-testid="budget-warnings">
              <AlertTriangle size={14} aria-hidden="true" />
              <span>{vi.status.budgetWarning(warnings.length)}</span>
            </div>
          ) : null}

          {statuses.length === 0 ? (
            <div className="usage-empty budgets-empty">
              <span className="usage-empty-icon" aria-hidden="true">
                <Wallet size={17} />
              </span>
              <p className="muted">{vi.models.budgets.empty}</p>
            </div>
          ) : (
            <ul className="budget-list">
              {statuses.map((status) => {
                const pct = budgetUsagePercent(status);
                const stateCls = budgetStateClass(status.state);
                const reserved = Number(status.reserved_usd);
                return (
                  <li
                    key={status.id}
                    className={`budget-row budget-card-${stateCls}`}
                    data-testid="budget-row"
                    data-state={status.state}
                  >
                    <div className="budget-row-top">
                      <span className={`budget-state budget-${stateCls}`}>
                        {budgetStateLabel(status.state)}
                      </span>
                      <span className="budget-label">
                        {budgetLabel({
                          scope: status.scope,
                          period: status.period,
                          ...(status.provider_id === undefined
                            ? {}
                            : { provider_id: status.provider_id }),
                        })}
                      </span>
                      <span className="budget-amount" data-testid="budget-spent-limit">
                        {vi.models.budgets.spent(
                          formatUsd(status.spent_usd),
                          formatUsd(status.limit_usd),
                        )}
                      </span>
                      <span className="budget-pct">{vi.models.dashboard.quotaPercent(pct)}</span>
                      <button
                        type="button"
                        className="ghost icon-button danger budget-remove-btn"
                        data-testid="budget-remove"
                        aria-label={vi.models.budgets.remove}
                        title={vi.models.budgets.remove}
                        disabled={savingBudget}
                        onClick={() => void removeBudget(status.id)}
                      >
                        <Trash2 size={14} aria-hidden="true" />
                      </button>
                    </div>
                    <div
                      className="pd-progress-track"
                      role="progressbar"
                      aria-valuenow={pct}
                      aria-valuemin={0}
                      aria-valuemax={100}
                    >
                      <span className={`pd-progress-fill pd-fill-${stateCls}`} style={{ width: `${pct}%` }} />
                    </div>
                    {Number.isFinite(reserved) && reserved > 0 ? (
                      <span className="pd-quota-reserved">
                        {vi.models.dashboard.reservedNote(formatUsd(status.reserved_usd))}
                      </span>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}

          <div className="budget-form-card">
            <h3>{vi.usage.addBudgetHeading}</h3>
            <form
              className="budget-form"
              onSubmit={(event) => {
                event.preventDefault();
                void addBudget();
              }}
            >
              <label className="budget-field">
                <span>{vi.models.budgets.scope}</span>
                <select
                  value={form.scope}
                  data-testid="budget-scope"
                  onChange={(event) =>
                    setForm((current) => ({
                      ...current,
                      scope: event.target.value === "provider" ? "provider" : "total",
                    }))
                  }
                >
                  <option value="total">{vi.models.budgets.total}</option>
                  <option value="provider">{vi.models.budgets.provider}</option>
                </select>
              </label>

              {form.scope === "provider" ? (
                <label className="budget-field">
                  <span>{vi.models.budgets.provider}</span>
                  <select
                    value={form.providerId}
                    data-testid="budget-provider"
                    onChange={(event) =>
                      setForm((current) => ({ ...current, providerId: event.target.value }))
                    }
                  >
                    <option value="">{vi.models.budgets.provider}</option>
                    {providers.map((provider) => (
                      <option key={provider.id} value={provider.id}>
                        {provider.name}
                      </option>
                    ))}
                  </select>
                </label>
              ) : null}

              <div className="budget-form-row">
                <label className="budget-field">
                  <span>{vi.models.budgets.period}</span>
                  <select
                    value={form.period}
                    data-testid="budget-period"
                    onChange={(event) =>
                      setForm((current) => ({
                        ...current,
                        period: event.target.value === "month" ? "month" : "day",
                      }))
                    }
                  >
                    <option value="day">{vi.models.budgets.periods.day}</option>
                    <option value="month">{vi.models.budgets.periods.month}</option>
                  </select>
                </label>

                <label className="budget-field">
                  <span>{vi.models.budgets.limit}</span>
                  <input
                    value={form.limit}
                    data-testid="budget-limit"
                    inputMode="decimal"
                    placeholder="1.50"
                    aria-invalid={formError !== null}
                    onChange={(event) => {
                      setForm((current) => ({ ...current, limit: event.target.value }));
                      setFormError(null);
                    }}
                  />
                </label>
              </div>

              <button
                type="submit"
                className="budget-submit-btn"
                data-testid="budget-add"
                disabled={savingBudget}
              >
                <Plus size={15} aria-hidden="true" />
                <span>{savingBudget ? vi.models.saving : vi.models.budgets.add}</span>
              </button>
            </form>
            {formError ? (
              <p className="error-text usage-inline-alert" data-testid="budget-error" role="alert">
                {formError}
              </p>
            ) : null}
            {budgetMessage ? <p className="error-text usage-inline-alert">{budgetMessage}</p> : null}
          </div>

          <div className="budget-policy-box">
            <ShieldCheck size={15} aria-hidden="true" />
            <p className="budget-policy">{vi.models.budgets.overBudget}</p>
          </div>
        </section>
      </div>
    </section>
  );
}

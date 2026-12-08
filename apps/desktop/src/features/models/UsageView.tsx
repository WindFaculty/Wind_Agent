import { useEffect, useState } from "react";
import type {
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
import { formatUsd, usageBarRows, type UsageBarRow } from "./usage";

const RANGES = [7, 30, 90] as const;

function Bars({
  title,
  rows,
  testId,
}: {
  title: string;
  rows: UsageBarRow[];
  testId: string;
}) {
  return (
    <section className="usage-bars" data-testid={testId}>
      <h3>{title}</h3>
      {rows.length === 0 ? (
        <p className="muted">{vi.usage.empty}</p>
      ) : (
        <ul className="usage-bar-list">
          {rows.map((row) => (
            <li key={row.key} data-testid="usage-bar-row" data-key={row.key}>
              <span className="usage-bar-key">{row.key}</span>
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
          ))}
        </ul>
      )}
    </section>
  );
}

export function UsageView({ providers }: { providers: ProviderInfo[] }) {
  const usageRevision = useHostStore((state) => state.usageRevision);
  const statuses = useBudgetStore((state) => state.statuses);
  const loadBudgets = useBudgetStore((state) => state.load);
  const settings = useSettingsStore((state) => state.settings);
  const saveSettings = useSettingsStore((state) => state.save);
  const [days, setDays] = useState<(typeof RANGES)[number]>(7);
  const [dayGroups, setDayGroups] = useState<UsageGroup[]>([]);
  const [providerGroups, setProviderGroups] = useState<UsageGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [form, setForm] = useState<BudgetFormValues>(EMPTY_BUDGET_FORM);
  const [formError, setFormError] = useState<string | null>(null);
  const [savingBudget, setSavingBudget] = useState(false);
  const [budgetMessage, setBudgetMessage] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setLoading(true);
    setError(null);
    const to = Date.now();
    const from = to - days * 24 * 60 * 60 * 1000;
    try {
      void Promise.all([
        activeHost().call("usage/summary", { from, to, group_by: "day" }),
        activeHost().call("usage/summary", { from, to, group_by: "provider" }),
      ])
        .then(([dayResult, providerResult]) => {
          if (!live) return;
          setDayGroups(dayResult.groups);
          setProviderGroups(providerResult.groups);
          setLoading(false);
        })
        .catch(() => {
          if (!live) return;
          setError(vi.usage.loadFailed);
          setLoading(false);
        });
    } catch {
      setError(vi.usage.loadFailed);
      setLoading(false);
    }
    return () => {
      live = false;
    };
  }, [days, usageRevision]);

  useEffect(() => {
    try {
      void loadBudgets(activeHost());
    } catch {
      // The runtime host is not ready yet; the next usage update refreshes.
    }
  }, [loadBudgets, usageRevision]);

  const warnings = budgetWarnings(statuses);

  async function saveBudgets(next: typeof settings.budgets) {
    setSavingBudget(true);
    setBudgetMessage(null);
    try {
      await saveSettings(activeHost(), { ...settings, budgets: next });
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
    const existing = settings.budgets ?? [];
    await saveBudgets([...existing, budgetFromForm(form, existing)]);
  }

  async function removeBudget(id: string) {
    const existing = settings.budgets ?? [];
    await saveBudgets(existing.filter((budget) => budget.id !== id));
  }

  const dayRows = usageBarRows(
    [...dayGroups].sort((left, right) => left.key.localeCompare(right.key)),
  ).rows;
  const providerRows = usageBarRows(
    [...providerGroups].sort((left, right) => left.key.localeCompare(right.key)),
  ).rows;

  return (
    <section className="usage-view" aria-label={vi.usage.title} data-testid="usage-view">
      <div className="usage-controls">
        <div className="segmented" role="group" aria-label={vi.usage.rangeLabel}>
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
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      {loading ? <p className="muted">{vi.usage.loading}</p> : null}
      <Bars title={vi.usage.byDay} rows={dayRows} testId="usage-bars-day" />
      <Bars title={vi.usage.byProvider} rows={providerRows} testId="usage-bars-provider" />

      <section className="panel budgets-panel" data-testid="budgets-panel">
        <h2>{vi.models.budgets.title}</h2>
        <p className="muted">{vi.models.budgets.hint}</p>
        {warnings.length > 0 ? (
          <p className="budget-warning-text" data-testid="budget-warnings">
            {vi.status.budgetWarning(warnings.length)}
          </p>
        ) : null}
        {statuses.length === 0 ? (
          <p className="muted">{vi.models.budgets.empty}</p>
        ) : (
          <ul className="budget-list">
            {statuses.map((status) => (
              <li
                key={status.id}
                className="budget-row"
                data-testid="budget-row"
                data-state={status.state}
              >
                <span className={`budget-state budget-${budgetStateClass(status.state)}`}>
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
                <button
                  type="button"
                  className="ghost small danger"
                  data-testid="budget-remove"
                  disabled={savingBudget}
                  onClick={() => void removeBudget(status.id)}
                >
                  {vi.models.budgets.remove}
                </button>
              </li>
            ))}
          </ul>
        )}

        <form
          className="budget-form"
          onSubmit={(event) => {
            event.preventDefault();
            void addBudget();
          }}
        >
          <label>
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
            <label>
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
          <label>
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
          <label>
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
          <button
            type="submit"
            className="primary"
            data-testid="budget-add"
            disabled={savingBudget}
          >
            {savingBudget ? vi.models.saving : vi.models.budgets.add}
          </button>
        </form>
        {formError ? (
          <p className="error-text" data-testid="budget-error">
            {formError}
          </p>
        ) : null}
        {budgetMessage ? <p className="error-text">{budgetMessage}</p> : null}
        <p className="muted budget-policy">{vi.models.budgets.overBudget}</p>
      </section>
    </section>
  );
}

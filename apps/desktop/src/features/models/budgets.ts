import type {
  Budget,
  BudgetPeriod,
  BudgetScope,
  BudgetStatus,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export interface BudgetFormValues {
  scope: BudgetScope;
  providerId: string;
  period: BudgetPeriod;
  limit: string;
}

export type BudgetFormError = "providerRequired" | "limitInvalid";

export const EMPTY_BUDGET_FORM: BudgetFormValues = {
  scope: "total",
  providerId: "",
  period: "day",
  limit: "",
};

/** Mirrors the host: a plain non-negative decimal, no sign/exponent. */
export function isBudgetLimit(value: string): boolean {
  const trimmed = value.trim();
  return /^\d+(\.\d+)?$/.test(trimmed) && Number.isFinite(Number(trimmed));
}

export function validateBudgetForm(values: BudgetFormValues): BudgetFormError | null {
  if (values.scope === "provider" && values.providerId.trim().length === 0) {
    return "providerRequired";
  }
  if (!isBudgetLimit(values.limit)) return "limitInvalid";
  return null;
}

export function budgetFormErrorLabel(error: BudgetFormError): string {
  return error === "providerRequired"
    ? vi.models.budgets.providerRequired
    : vi.models.budgets.limitInvalid;
}

export function budgetFromForm(values: BudgetFormValues, existing: readonly Budget[]): Budget {
  const providerId = values.scope === "provider" ? values.providerId.trim() : undefined;
  const base = `budget-${values.scope}-${providerId ?? "total"}-${values.period}`;
  let id = base;
  let suffix = 2;
  while (existing.some((budget) => budget.id === id)) {
    id = `${base}-${suffix}`;
    suffix += 1;
  }
  return {
    id,
    scope: values.scope,
    ...(providerId === undefined ? {} : { provider_id: providerId }),
    period: values.period,
    limit_usd: values.limit.trim(),
  };
}

export function budgetWarnings(statuses: readonly BudgetStatus[]): BudgetStatus[] {
  return statuses.filter((status) => status.state !== "ok");
}

export function budgetStateLabel(state: BudgetStatus["state"]): string {
  return vi.models.budgets.states[state];
}

export function budgetStateClass(state: BudgetStatus["state"]): string {
  return state === "exceeded" ? "danger" : state === "warn" ? "warn" : "ok";
}

export function budgetLabel(budget: {
  scope: BudgetScope;
  period: BudgetPeriod;
  provider_id?: string;
}): string {
  const scope = budget.scope === "provider" ? (budget.provider_id ?? vi.models.budgets.provider) : vi.models.budgets.total;
  const period = vi.models.budgets.periods[budget.period];
  return vi.models.budgets.label(scope, period);
}

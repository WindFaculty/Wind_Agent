import { expect, test } from "bun:test";
import type { Budget, BudgetStatus } from "../../generated/protocol";
import {
  budgetFromForm,
  budgetLabel,
  budgetStateClass,
  budgetWarnings,
  isBudgetLimit,
  validateBudgetForm,
} from "./budgets";

function status(overrides: Partial<BudgetStatus>): BudgetStatus {
  return {
    id: "b",
    scope: "total",
    period: "day",
    limit_usd: "10",
    spent_usd: "1",
    reserved_usd: "0",
    state: "ok",
    ...overrides,
  };
}

test("budget limits must be plain non-negative decimals", () => {
  expect(isBudgetLimit("0")).toBe(true);
  expect(isBudgetLimit("1.50")).toBe(true);
  expect(isBudgetLimit("")).toBe(false);
  expect(isBudgetLimit("-1")).toBe(false);
  expect(isBudgetLimit("1e3")).toBe(false);
  expect(isBudgetLimit("abc")).toBe(false);
});

test("budget form validation requires a provider for provider scope", () => {
  expect(
    validateBudgetForm({ scope: "total", providerId: "", period: "day", limit: "5" }),
  ).toBeNull();
  expect(
    validateBudgetForm({ scope: "provider", providerId: "", period: "day", limit: "5" }),
  ).toBe("providerRequired");
  expect(
    validateBudgetForm({ scope: "provider", providerId: "nvidia", period: "day", limit: "5" }),
  ).toBeNull();
  expect(
    validateBudgetForm({ scope: "total", providerId: "", period: "day", limit: "x" }),
  ).toBe("limitInvalid");
});

test("budget form serialises to a stable unique Budget", () => {
  const existing: Budget[] = [
    { id: "budget-total-total-day", scope: "total", period: "day", limit_usd: "5" },
  ];
  const budget = budgetFromForm(
    { scope: "total", providerId: "", period: "day", limit: " 7.5 " },
    existing,
  );
  expect(budget).toEqual({
    id: "budget-total-total-day-2",
    scope: "total",
    period: "day",
    limit_usd: "7.5",
  });
  const providerBudget = budgetFromForm(
    { scope: "provider", providerId: "nvidia", period: "month", limit: "20" },
    existing,
  );
  expect(providerBudget).toEqual({
    id: "budget-provider-nvidia-month",
    scope: "provider",
    provider_id: "nvidia",
    period: "month",
    limit_usd: "20",
  });
});

test("budget warnings and labels cover states and scopes", () => {
  const statuses = [
    status({ id: "ok" }),
    status({ id: "warn", state: "warn" }),
    status({ id: "exceeded", state: "exceeded" }),
  ];
  expect(budgetWarnings(statuses).map((entry) => entry.id)).toEqual(["warn", "exceeded"]);
  expect(budgetStateClass("ok")).toBe("ok");
  expect(budgetStateClass("warn")).toBe("warn");
  expect(budgetStateClass("exceeded")).toBe("danger");
  expect(budgetLabel({ scope: "total", period: "day" })).toBe("Tổng · ngày");
  expect(budgetLabel({ scope: "provider", period: "month", provider_id: "nvidia" })).toBe(
    "nvidia · tháng",
  );
});

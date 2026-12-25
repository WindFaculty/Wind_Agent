import type { Catalog } from "@/entities/catalog";
import { useBudgets } from "@/entities/usage";
import type { BudgetScope, UsageBudget } from "@/shared/api";
import { formatUsd } from "@/shared/lib/format";
import { Meter } from "@/shared/ui/State";
import css from "./Dashboard.module.css";
import { ratio } from "./figures";

const SCOPES: Record<BudgetScope, string> = {
  total: "Tất cả",
  provider: "Provider",
  background: "Việc chạy nền",
  department: "Phòng ban",
  project: "Dự án",
  employee: "Nhân viên",
  task: "Công việc",
};

/** Shown only when there are limits. */
export function Budgets({ catalog }: { catalog: Catalog }) {
  const budgets = useBudgets();
  if (budgets.status !== "ready" || budgets.data.length === 0) return null;
  const nameOf = ({ scope, provider_id, scope_id, period }: UsageBudget) => {
    const provider = catalog.providers.find((entry) => entry.provider_id === provider_id)?.name ?? provider_id;
    return `${provider ?? [SCOPES[scope], scope_id].filter(Boolean).join(" ")}, mỗi ${period === "day" ? "ngày" : "tháng"}`;
  };
  return (
    <section>
      <header className={css.title}>
        <h2>Ngân sách</h2>
      </header>
      <ul className={css.budgets}>
        {budgets.data.map((budget) => (
          <li key={budget.budget_id}>
            <span>{nameOf(budget)}</span>
            <Meter
              value={Math.min(1, ratio(Number(budget.spent_usd), Number(budget.limit_usd)))}
              tone={budget.state === "ok" ? "run" : "need"}
              label={`Đã dùng ngân sách ${nameOf(budget)}`}
            />
            <span>
              {budget.state === "exceeded" && "Hết ngân sách, "}
              {formatUsd(budget.spent_usd)} trên {formatUsd(budget.limit_usd)}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

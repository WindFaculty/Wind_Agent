import type { Provider, QuotaWindow } from "@/shared/api";
import { formatPercent } from "@/shared/lib/format";
import { Meter } from "@/shared/ui/State";

const WINDOWS: Record<QuotaWindow, string> = { day: "ngày", week: "tuần", month: "tháng" };

/** How much of a provider's own limit is used; the provider may not tell. */
export const QuotaMeter = ({ provider: { name, quota } }: { provider: Provider }) =>
  quota ? (
    <div>
      {formatPercent(quota.used_ratio)} hạn mức {WINDOWS[quota.window]}
      <Meter value={quota.used_ratio} tone={quota.used_ratio > 0.9 ? "need" : "run"} label={`Hạn mức ${name}`} />
    </div>
  ) : (
    <span>Không rõ</span>
  );

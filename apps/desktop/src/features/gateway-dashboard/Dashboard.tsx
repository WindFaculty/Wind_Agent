import { useState } from "react";
import { providersInUse, trouble, type Catalog } from "@/entities/catalog";
import { useCalls, useUsage } from "@/entities/usage";
import { useNow } from "@/shared/lib/clock";
import { Button } from "@/shared/ui/Button";
import { PageHead } from "@/shared/ui/Page";
import { Segmented } from "@/shared/ui/Segmented";
import { Budgets } from "./Budgets";
import css from "./Dashboard.module.css";
import { DayChart } from "./DayChart";
import { ModelUse } from "./ModelUse";
import { Numbers } from "./Numbers";
import { ProviderStatus } from "./ProviderStatus";
import { RecentCalls } from "./RecentCalls";
import { useKept } from "./useKept";

const CHART_DAYS = 30;
const RANGES = {
  "1": { days: 1, words: "hôm nay", before: "Hôm qua" },
  "7": { days: 7, words: "7 ngày gần đây", before: "7 ngày trước đó" },
  "30": { days: 30, words: "30 ngày gần đây", before: "30 ngày trước đó" },
} as const;

/** What is on, in words: only claims a provider works when it has answered. */
function condition(catalog: Catalog): string {
  const { providers, models, auto } = catalog;
  const used = providersInUse(catalog);
  const well = used.filter((provider) => trouble(provider) === undefined);
  const count = {
    working: well.filter((provider) => provider.health.state === "healthy").length,
    untested: well.filter((provider) => provider.health.state === "unknown").length,
    troubled: used.length - well.length,
    keyless: providers.filter((provider) => provider.enabled && !used.includes(provider)).length,
  };
  return [
    count.working > 0 && `${count.working} provider hoạt động`,
    count.untested > 0 && `${count.untested} provider chưa kiểm tra`,
    count.troubled > 0 && `${count.troubled} provider cần xử lý`,
    count.keyless > 0 && `${count.keyless} provider chưa thiết lập`,
    `${models.filter((model) => model.enabled).length} model đang bật`,
    `Auto model ${auto.enabled ? `chọn theo ${auto.mode === "tiers" ? "sức mạnh" : "rule"}` : "đang tắt"}`,
  ]
    .filter(Boolean)
    .join(", ");
}

interface Props {
  catalog: Catalog;
  onProviders(): void;
  onLog(): void;
}

export function Dashboard({ catalog, onProviders, onLog }: Props) {
  const now = useNow();
  const [range, setRange] = useState<keyof typeof RANGES>("1");
  const { days, words, before } = RANGES[range];
  const chosen = useKept(useUsage(now, days));
  const earlier = useKept(useUsage(now, days, days));
  const daily = useUsage(now, CHART_DAYS);
  const calls = useKept(useCalls(now, days, {}).state);
  const states = [chosen, earlier, daily, calls];
  const failed = states.find((state) => state.status === "error");

  return (
    <>
      <PageHead title="Tổng quan" lead={`${condition(catalog)}.`}>
        <Segmented
          label="Khoảng thời gian"
          value={range}
          options={[
            ["1", "Hôm nay"],
            ["7", "7 ngày"],
            ["30", "30 ngày"],
          ]}
          onChange={setRange}
        />
      </PageHead>
      {failed?.status === "error" ? (
        <p role="alert">
          Không đọc được số liệu: {failed.error.message}{" "}
          <Button onClick={() => states.forEach((state) => state.status === "error" && state.retry())}>Thử lại</Button>
        </p>
      ) : chosen.status !== "ready" || earlier.status !== "ready" || daily.status !== "ready" || calls.status !== "ready" ? (
        <p className={css.muted}>Đang tính số liệu.</p>
      ) : (
        <>
          <Numbers totals={chosen.data.totals} earlier={earlier.data.totals} before={before} calls={calls.data.calls} />
          <div className={css.columns}>
            <div>
              <DayChart days={daily.data.days} now={now} count={CHART_DAYS} chosen={days} />
            </div>
            <div>
              <ProviderStatus catalog={catalog} used={chosen.data.providers} words={words} onOpen={onProviders} />
              <Budgets catalog={catalog} />
            </div>
            <div>
              <ModelUse catalog={catalog} models={chosen.data.models} words={words} />
            </div>
            <div>
              <RecentCalls calls={calls.data.calls} words={words} onOpen={onLog} />
            </div>
          </div>
        </>
      )}
    </>
  );
}

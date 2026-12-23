import { QuotaMeter, trouble, useModelName, type Catalog } from "@/entities/catalog";
import { tokenCount, useUsage } from "@/entities/usage";
import type { UsageDayTotals } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatCount, formatTime, formatUsd } from "@/shared/lib/format";
import { Button } from "@/shared/ui/Button";
import { PageHead } from "@/shared/ui/Page";
import { Meter } from "@/shared/ui/State";
import css from "./Dashboard.module.css";
import { dayBars } from "./figures";

const DAYS = 14;

function DayChart({ days, now }: { days: UsageDayTotals[]; now: number }) {
  const bars = dayBars(days, now, DAYS);
  const most = Math.max(...bars.map((bar) => bar.tokens), 1);
  return (
    <ol className={css.chart}>
      {bars.map(({ day, date, tokens, cost }, index) => (
        <li key={day} title={`Ngày ${date}: ${formatCount(tokens)} token, ${formatUsd(cost)}`}>
          <i style={{ height: `${(tokens / most) * 100}%` }} data-today={index === bars.length - 1 || undefined} />
          <span>{Number(day.slice(-2))}</span>
          <span className={css.hidden}>{formatCount(tokens)} token</span>
        </li>
      ))}
    </ol>
  );
}

export function Dashboard({ catalog, onProvider }: { catalog: Catalog; onProvider(): void }) {
  const now = useNow();
  const nameOf = useModelName();
  const today = useUsage(now, 1);
  const recent = useUsage(now, DAYS);
  if (today.status === "error" || recent.status === "error") {
    const failed = today.status === "error" ? today : recent;
    return failed.status === "error" ? (
      <p role="alert">
        Không đọc được số liệu: {failed.error.message} <Button onClick={failed.retry}>Thử lại</Button>
      </p>
    ) : null;
  }
  if (today.status === "loading" || recent.status === "loading") return <p className={css.muted}>Đang tính số liệu.</p>;

  const { totals, models } = today.data;
  const { providers } = catalog;
  const calls = new Set(catalog.models.filter((model) => model.enabled).map((model) => model.provider_id));
  // The host knows many providers; those without a key and without a model in use were never set up.
  const enabled = providers.filter(
    ({ enabled, credential_saved, provider_id }) => enabled && (credential_saved || calls.has(provider_id)),
  );
  const healthy = enabled.filter((provider) => trouble(provider) === undefined);
  const latencies = enabled.flatMap((provider) => provider.latency_ms ?? []);
  const lead = [
    `${healthy.length} trên ${enabled.length} provider hoạt động`,
    `${catalog.models.filter((model) => model.enabled).length} model đang bật`,
    ...(latencies.length > 0
      ? [`độ trễ trung bình ${formatCount(Math.round(latencies.reduce((sum, ms) => sum + ms, 0) / latencies.length))} ms`]
      : []),
  ].join(", ");
  const used = models
    .map((entry) => ({ ...entry, tokens: tokenCount(entry.totals.tokens) }))
    .toSorted((a, b) => b.tokens - a.tokens)
    .slice(0, 8);
  const troubled = enabled.flatMap((provider) => {
    const reason = trouble(provider);
    return reason === undefined ? [] : [{ provider, reason }];
  });

  return (
    <>
      <PageHead title={`Hôm nay dùng ${formatCount(tokenCount(totals.tokens))} token, ${formatUsd(totals.cost_usd)}`} lead={`${lead}.`} />
      <div className={css.columns}>
        <div>
          <section>
            <h2>Token mỗi ngày, {DAYS} ngày gần đây</h2>
            <DayChart days={recent.data.days} now={now} />
          </section>
          <section>
            <h2>Theo model, hôm nay</h2>
            {used.length === 0 && <p className={css.muted}>Hôm nay chưa gọi model nào.</p>}
            <ul className={css.models}>
              {used.map((entry) => (
                <li key={`${entry.provider_id}/${entry.model_id}`}>
                  <span>{nameOf(entry)}</span>
                  <Meter value={entry.tokens / (used[0]?.tokens || 1)} label={`Phần dùng ${nameOf(entry)}`} />
                  <span>
                    {formatCount(entry.tokens)}, {Number(entry.totals.cost_usd) === 0 ? "miễn phí" : formatUsd(entry.totals.cost_usd)}
                  </span>
                </li>
              ))}
            </ul>
          </section>
        </div>
        <div>
          <section>
            <h2>Cần chú ý</h2>
            {troubled.length === 0 && <p className={css.muted}>Mọi provider đang bật đều hoạt động.</p>}
            <ul className={css.notices}>
              {troubled.map(({ provider, reason }) => (
                <li key={provider.provider_id}>
                  <div>
                    <b>{provider.name}</b>
                    <p className={css.muted}>
                      {reason}
                      {provider.health.retry_at_ms !== undefined && `, mở lại lúc ${formatTime(provider.health.retry_at_ms)}`}
                    </p>
                  </div>
                  <Button onClick={onProvider}>Xem</Button>
                </li>
              ))}
            </ul>
          </section>
          {enabled.some((provider) => provider.quota) && (
            <section>
              <h2>Hạn mức đã dùng</h2>
              <ul className={css.quotas}>
                {enabled
                  .filter((provider) => provider.quota)
                  .map((provider) => (
                    <li key={provider.provider_id}>
                      <span>{provider.name}</span>
                      <QuotaMeter provider={provider} />
                    </li>
                  ))}
              </ul>
            </section>
          )}
        </div>
      </div>
    </>
  );
}

import { useState } from "react";
import { tokenCount } from "@/entities/usage";
import type { UsageDayTotals, UsageTotals } from "@/shared/api";
import { formatCount, formatDecimal, formatUsd } from "@/shared/lib/format";
import { Segmented } from "@/shared/ui/Segmented";
import css from "./DayChart.module.css";
import { daysUpTo, parts, ticks, type Measure } from "./figures";

const NAMES: Record<Measure, readonly string[]> = {
  tokens: ["Token vào", "Token ra"],
  cost: ["Chi phí"],
  calls: ["Thành công", "Có lỗi"],
};
/** One date is written for this many days, counting back from today. */
const DATE_EVERY = 3;

const about = ({ tokens, calls, errors, cost_usd }: UsageTotals): [string, string][] => [
  ["Token vào", formatCount(tokens.input_tokens)],
  ["Token ra", formatCount(tokens.output_tokens)],
  ["Yêu cầu", formatCount(calls)],
  ["Có lỗi", formatCount(errors)],
  ["Chi phí", formatUsd(cost_usd)],
];

interface Props {
  days: UsageDayTotals[];
  now: number;
  /** Days in the chart. */
  count: number;
  /** Days of the chosen range, the last of the chart. */
  chosen: number;
}

export function DayChart({ days, now, count, chosen }: Props) {
  const [measure, setMeasure] = useState<Measure>("tokens");
  const [at, setAt] = useState<number>();
  const bars = daysUpTo(now, count, chosen, days);
  const sums = bars.map(({ totals }) => parts(measure, totals).reduce((sum, part) => sum + part, 0));
  const axis = ticks(Math.max(...sums), measure !== "cost");
  const top = axis.at(-1) || 1;
  const shown = at === undefined ? undefined : bars[at];
  const move = (step: number) => setAt((old) => Math.min(count - 1, Math.max(0, (old ?? count) + step)));
  return (
    <section className={css.section}>
      <header className={css.head}>
        <h2>Mỗi ngày, {count} ngày gần đây</h2>
        <ul className={css.legend}>
          {NAMES[measure].length > 1 && NAMES[measure].map((name) => <li key={name}>{name}</li>)}
        </ul>
        <Segmented
          label="Số liệu của biểu đồ"
          value={measure}
          options={[
            ["tokens", "Token"],
            ["cost", "Chi phí"],
            ["calls", "Yêu cầu"],
          ]}
          onChange={setMeasure}
        />
      </header>
      {bars.every(({ totals }) => totals.calls === 0) ? (
        <p className={css.empty}>Chưa có yêu cầu nào trong {count} ngày. Nhắn agent ở trang Agent, số liệu sẽ hiện ở đây.</p>
      ) : (
        <div className={css.plot} data-measure={measure}>
          <ol className={css.axis} aria-hidden>
            {axis.map((tick) => (
              <li key={tick} style={{ bottom: `${(tick / top) * 100}%` }}>
                <span>{measure === "cost" ? formatDecimal(String(tick)) : formatCount(tick)}</span>
              </li>
            ))}
          </ol>
          <ol
            className={css.bars}
            aria-label="Từng ngày, dùng phím mũi tên trái và phải để xem"
            tabIndex={0}
            onPointerLeave={() => setAt(undefined)}
            onBlur={() => setAt(undefined)}
            onKeyDown={({ key }) => (key === "ArrowLeft" ? move(-1) : key === "ArrowRight" && move(1))}
          >
            {bars.map(({ day, date, totals, chosen: strong }, index) => (
              <li
                key={day}
                data-chosen={strong || undefined}
                data-at={index === at || undefined}
                onPointerEnter={() => setAt(index)}
              >
                {parts(measure, totals).map((part, series) =>
                  part > 0 ? <i key={NAMES[measure][series]} style={{ height: `${(part / top) * 100}%` }} /> : null,
                )}
                {(count - 1 - index) % DATE_EVERY === 0 && <time dateTime={day}>{date}</time>}
                <span className={css.hidden}>
                  Ngày {date}: {formatCount(tokenCount(totals.tokens))} token, {formatCount(totals.calls)} yêu cầu,{" "}
                  {formatUsd(totals.cost_usd)}
                </span>
              </li>
            ))}
          </ol>
          {shown && at !== undefined && (
            <div
              className={css.tip}
              role="status"
              data-side={at < count / 2 ? "right" : "left"}
              style={{ "--at": (at + 0.5) / count } as React.CSSProperties}
            >
              <b>Ngày {shown.date}</b>
              <dl>
                {about(shown.totals).map(([name, value]) => (
                  <div key={name}>
                    <dt>{name}</dt>
                    <dd>{value}</dd>
                  </div>
                ))}
              </dl>
            </div>
          )}
        </div>
      )}
    </section>
  );
}

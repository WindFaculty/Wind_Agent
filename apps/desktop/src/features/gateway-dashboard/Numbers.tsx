import { tokenCount } from "@/entities/usage";
import type { UsageCall, UsageTotals } from "@/shared/api";
import { formatCount, formatPercent, formatUsd } from "@/shared/lib/format";
import css from "./Dashboard.module.css";
import { median, ratio } from "./figures";

/** How many of the newest calls the response time is taken from. */
const SAMPLE = 50;

interface Props {
  totals: UsageTotals;
  earlier: UsageTotals;
  /** Names the range before, such as "Hôm qua". */
  before: string;
  /** Newest first. */
  calls: readonly UsageCall[];
}

export function Numbers({ totals, earlier, before, calls }: Props) {
  const { tokens } = totals;
  const answered = calls.filter((call) => call.ok && call.model_id !== "").slice(0, SAMPLE);
  const time = median(answered.flatMap((call) => call.duration_ms ?? []));
  const first = median(answered.flatMap((call) => call.first_byte_ms ?? []));
  const past = (value: string) => `${before}: ${earlier.calls > 0 ? value : "không có yêu cầu"}`;
  const success = ({ calls: all, errors }: UsageTotals) => formatPercent(ratio(all - errors, all));
  const cells: [name: string, value: string, notes: string[]][] = [
    [
      "Token",
      formatCount(tokenCount(tokens)),
      [
        `${formatCount(tokens.input_tokens)} vào, ${formatCount(tokens.output_tokens)} ra`,
        past(formatCount(tokenCount(earlier.tokens))),
      ],
    ],
    [
      "Chi phí",
      formatUsd(totals.cost_usd),
      [
        totals.calls > 0 ? `${formatUsd(String(ratio(Number(totals.cost_usd), totals.calls)))} mỗi yêu cầu` : "Chưa phát sinh",
        past(formatUsd(earlier.cost_usd)),
      ],
    ],
    ["Yêu cầu", formatCount(totals.calls), [`${formatCount(totals.errors)} có lỗi`, past(formatCount(earlier.calls))]],
    [
      "Thành công",
      totals.calls > 0 ? success(totals) : "-",
      [`${formatCount(totals.calls - totals.errors)} trên ${formatCount(totals.calls)} yêu cầu`, past(success(earlier))],
    ],
    [
      "Thời gian trả lời",
      time === undefined ? "-" : `${formatCount(Math.round(time))} ms`,
      [
        first === undefined ? "Chưa đo được chữ đầu tiên" : `Chữ đầu tiên sau ${formatCount(Math.round(first))} ms`,
        answered.length > 0 ? `Trung vị ${answered.length} yêu cầu gần nhất` : "Chưa có yêu cầu nào",
      ],
    ],
    [
      "Đọc lại từ cache",
      tokens.input_tokens > 0 ? formatPercent(ratio(tokens.cached_tokens, tokens.input_tokens)) : "-",
      [`${formatCount(tokens.cached_tokens)} token vào`, past(formatPercent(ratio(earlier.tokens.cached_tokens, earlier.tokens.input_tokens)))],
    ],
  ];
  return (
    <dl className={css.numbers}>
      {cells.map(([name, value, notes]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd>{value}</dd>
          {notes.map((note) => (
            <dd key={note}>{note}</dd>
          ))}
        </div>
      ))}
    </dl>
  );
}

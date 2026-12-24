import type { CodexLimitWindow } from "@/shared/api";
import { formatPercent, formatSpan, formatWhen } from "@/shared/lib/format";
import { Meter } from "@/shared/ui/State";

const DAY = 24 * 60;

/** "5 giờ", "7 ngày". */
export const windowName = (minutes: number | undefined): string =>
  minutes === undefined ? "" : minutes >= DAY && minutes % DAY === 0 ? `${minutes / DAY} ngày` : formatSpan(minutes * 60_000);

/** Usage of a signed-in account, one line for each window it is limited by. */
export const AccountLimits = ({ limits }: { limits: CodexLimitWindow[] }) =>
  limits.map(({ used_percent, window_minutes, resets_at_ms }) => {
    const name = `hạn mức ${windowName(window_minutes)}`.trim();
    return (
      <div key={name}>
        {formatPercent(used_percent / 100)} {name}
        {resets_at_ms !== undefined && `, đặt lại ${formatWhen(resets_at_ms)}`}
        <Meter value={used_percent / 100} tone={used_percent > 90 ? "need" : "run"} label={`Đã dùng ${name}`} />
      </div>
    );
  });

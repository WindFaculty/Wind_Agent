import { tokenCount, utcOffset } from "@/entities/usage";
import type { UsageDayTotals } from "@/shared/api";

/** One bar per day up to today, with the days that had no calls. Days are those of this computer. */
export function dayBars(days: readonly UsageDayTotals[], now: number, count: number) {
  const known = new Map(days.map((entry) => [entry.day, entry.totals]));
  return Array.from({ length: count }, (_, index) => {
    const day = new Date(now + utcOffset(now) * 60_000 - (count - 1 - index) * 86_400_000).toISOString().slice(0, 10);
    const totals = known.get(day);
    return {
      day,
      date: `${day.slice(8)}/${day.slice(5, 7)}`,
      tokens: totals ? tokenCount(totals.tokens) : 0,
      cost: totals?.cost_usd ?? "0",
    };
  });
}

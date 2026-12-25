import { tokenCount, utcOffset } from "@/entities/usage";
import type { UsageDayTotals, UsageTotals } from "@/shared/api";

export type Measure = "tokens" | "cost" | "calls";

export interface Day {
  day: string;
  /** "24/12". */
  date: string;
  totals: UsageTotals;
  /** Whether the chosen range covers it. */
  chosen: boolean;
}

export const NOTHING: UsageTotals = {
  calls: 0,
  errors: 0,
  error_rate: 0,
  cost_usd: "0",
  tokens: { input_tokens: 0, output_tokens: 0, reasoning_tokens: 0, cached_tokens: 0 },
};

/** Every day up to today, also those without calls. Days are those of this computer. */
export function daysUpTo(now: number, count: number, chosen: number, days: readonly UsageDayTotals[]): Day[] {
  const known = new Map(days.map((entry) => [entry.day, entry.totals]));
  return Array.from({ length: count }, (_, index) => {
    const ago = count - 1 - index;
    const day = new Date(now + utcOffset(now) * 60_000 - ago * 86_400_000).toISOString().slice(0, 10);
    return { day, date: `${day.slice(8)}/${day.slice(5, 7)}`, totals: known.get(day) ?? NOTHING, chosen: ago < chosen };
  });
}

/** The two parts of a bar, from the baseline up. */
export function parts(measure: Measure, { tokens, calls, errors, cost_usd }: UsageTotals): readonly [number, number] {
  switch (measure) {
    case "tokens":
      return [tokens.input_tokens, tokens.output_tokens];
    case "calls":
      return [calls - errors, errors];
    case "cost":
      return [Number(cost_usd), 0];
  }
}

/** Round numbers from 0 to at least `most`, at most five of them. */
export function ticks(most: number, whole: boolean): number[] {
  if (most <= 0) return [0];
  const rough = most / 4;
  const power = 10 ** Math.floor(Math.log10(rough));
  const found = [1, 2, 2.5, 5, 10].map((step) => step * power).find((step) => step >= rough * (1 - 1e-9)) ?? rough;
  const step = whole ? Math.max(1, Math.ceil(found)) : found;
  const count = Math.ceil(most / step - 1e-9);
  return Array.from({ length: count + 1 }, (_, index) => index * step);
}

export function median(values: readonly number[]): number | undefined {
  const sorted = values.toSorted((a, b) => a - b);
  const middle = sorted.length >> 1;
  const [low, high] = [sorted[sorted.length % 2 === 0 ? middle - 1 : middle], sorted[middle]];
  return low === undefined || high === undefined ? undefined : (low + high) / 2;
}

/** Part of `whole`, 0 when there is nothing to divide. */
export const ratio = (part: number, whole: number): number => (whole > 0 ? part / whole : 0);

export const byTokens = (a: { totals: UsageTotals }, b: { totals: UsageTotals }): number =>
  tokenCount(b.totals.tokens) - tokenCount(a.totals.tokens) || b.totals.calls - a.totals.calls;

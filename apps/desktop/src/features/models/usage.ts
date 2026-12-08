import type { UsageGroup } from "../../generated/protocol";

export interface UsageBarRow {
  key: string;
  input: number;
  output: number;
  costUsd?: string;
  total: number;
  inputPercent: number;
  outputPercent: number;
}

export interface UsageBars {
  rows: UsageBarRow[];
  maxTokens: number;
}

function percent(value: number, max: number): number {
  if (max <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round((value / max) * 100)));
}

/** Simple in/out bars scaled against the largest group in the same view. */
export function usageBarRows(groups: readonly UsageGroup[]): UsageBars {
  const totals = groups.map(
    (group) => Number(group.input_tokens) + Number(group.output_tokens),
  );
  const maxTokens = Math.max(0, ...totals);
  const rows = groups.map((group, index) => {
    const input = Number(group.input_tokens);
    const output = Number(group.output_tokens);
    return {
      key: group.key,
      input,
      output,
      ...(group.cost_usd === undefined ? {} : { costUsd: group.cost_usd }),
      total: totals[index] ?? 0,
      inputPercent: percent(input, maxTokens),
      outputPercent: percent(output, maxTokens),
    };
  });
  return { rows, maxTokens };
}

export function formatTokenCount(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}

export function formatUsd(value: string | undefined): string {
  if (value === undefined || value.trim().length === 0) return "—";
  const number = Number(value);
  if (!Number.isFinite(number)) return value;
  // Cents for normal amounts; four digits only for sub-cent amounts.
  const digits = number !== 0 && Math.abs(number) < 0.01 ? 4 : 2;
  return `${number.toLocaleString("vi-VN", {
    minimumFractionDigits: 2,
    maximumFractionDigits: digits,
  })} USD`;
}

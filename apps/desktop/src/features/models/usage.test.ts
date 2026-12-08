import { expect, test } from "bun:test";
import type { UsageGroup } from "../../generated/protocol";
import { formatTokenCount, formatUsd, usageBarRows } from "./usage";

function group(key: string, input: number, output: number, cost?: string): UsageGroup {
  return {
    key,
    input_tokens: input,
    output_tokens: output,
    reasoning_tokens: 0,
    cache_tokens: 0,
    calls: 1,
    ...(cost === undefined ? {} : { cost_usd: cost }),
  };
}

test("usage bars scale in/out tokens against the largest group", () => {
  const { rows, maxTokens } = usageBarRows([
    group("2026-12-01", 100, 50, "0.10"),
    group("2026-12-02", 200, 100, "0.20"),
    group("2026-12-03", 0, 0),
  ]);
  expect(maxTokens).toBe(300);
  expect(rows[1]).toEqual({
    key: "2026-12-02",
    input: 200,
    output: 100,
    costUsd: "0.20",
    total: 300,
    inputPercent: 67,
    outputPercent: 33,
  });
  expect(rows[2]?.total).toBe(0);
  expect(rows[2]?.inputPercent).toBe(0);
  expect(rows[0]?.costUsd).toBe("0.10");
});

test("usage bars handle an empty summary", () => {
  const { rows, maxTokens } = usageBarRows([]);
  expect(rows).toEqual([]);
  expect(maxTokens).toBe(0);
});

test("cost and token formatting keep missing values readable", () => {
  expect(formatUsd("1.2345")).toContain("USD");
  expect(formatUsd(undefined)).toBe("—");
  expect(formatUsd("not money")).toBe("not money");
  expect(formatTokenCount(999)).toBe("999");
  expect(formatTokenCount(1_500)).toBe("1.5k");
  expect(formatTokenCount(2_000_000)).toBe("2.0M");
});

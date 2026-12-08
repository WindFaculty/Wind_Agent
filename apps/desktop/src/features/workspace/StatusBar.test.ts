import { expect, test } from "bun:test";
import { contextUsagePercent } from "./StatusBar";

test("context usage is derived from the latest call usage and the catalog window", () => {
  const usage = {
    input_tokens: 1_000,
    output_tokens: 200,
    reasoning_tokens: 50,
    cache_tokens: 9_999,
  };
  expect(contextUsagePercent(usage, 5_000)).toBe(25);
  expect(contextUsagePercent(usage, undefined)).toBeNull();
  expect(contextUsagePercent(undefined, 5_000)).toBeNull();
  expect(contextUsagePercent(usage, 0)).toBeNull();
});

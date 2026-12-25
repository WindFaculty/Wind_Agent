import { expect, test } from "bun:test";
import { daysUpTo, median, NOTHING, parts, ratio, ticks } from "./figures";

test("days without calls are shown, and only the chosen ones stand out", () => {
  const now = new Date(2026, 11, 24, 15, 30).getTime();
  const busy = { ...NOTHING, calls: 3 };
  const days = daysUpTo(now, 4, 2, [{ day: "2026-12-22", totals: busy }]);
  expect(days.map(({ date, totals, chosen }) => [date, totals.calls, chosen])).toEqual([
    ["21/12", 0, false],
    ["22/12", 3, false],
    ["23/12", 0, true],
    ["24/12", 0, true],
  ]);
});

test("the axis has round numbers that reach the highest bar", () => {
  expect(ticks(0, true)).toEqual([0]);
  expect(ticks(2, true)).toEqual([0, 1, 2]);
  expect(ticks(9, true)).toEqual([0, 3, 6, 9]);
  expect(ticks(88_400, true)).toEqual([0, 25_000, 50_000, 75_000, 100_000]);
  expect(ticks(0.34, false).map((tick) => tick.toFixed(2))).toEqual(["0.00", "0.10", "0.20", "0.30", "0.40"]);
  for (const most of [1, 7, 13, 99, 101, 12_345, 9_999_999]) {
    const axis = ticks(most, true);
    expect(axis.at(-1)).toBeGreaterThanOrEqual(most);
    expect(axis.length).toBeLessThanOrEqual(5);
  }
});

test("a bar of calls separates those that failed", () => {
  expect(parts("calls", { ...NOTHING, calls: 5, errors: 2 })).toEqual([3, 2]);
  expect(parts("cost", { ...NOTHING, cost_usd: "0.34" })).toEqual([0.34, 0]);
});

test("the middle of an even list lies between two values", () => {
  expect(median([])).toBeUndefined();
  expect(median([900, 100, 200])).toBe(200);
  expect(median([400, 100, 200, 300])).toBe(250);
  expect(ratio(1, 0)).toBe(0);
});

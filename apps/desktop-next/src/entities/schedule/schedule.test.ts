import { expect, test } from "bun:test";
import type { Run, Schedule, ScheduleTrigger } from "@/shared/api";
import { applyScheduleEvent, describeTrigger, latestRuns, newTiming, timingOf, toInput, triggerOf } from "./model";

const NOW = new Date(2026, 11, 24, 9, 30).getTime();
const same = (trigger: ScheduleTrigger) => triggerOf(timingOf(trigger, NOW), trigger);

test("a trigger that passes through the form unchanged stays the same", () => {
  const triggers: ScheduleTrigger[] = [
    { type: "cron", expr: "5 7 * * 1-5" },
    { type: "cron", expr: "0 8 * * *", timezone: "Asia/Tokyo" },
    { type: "cron", expr: "*/10 9-17 1 * *", timezone: "UTC" },
    { type: "every", every_ms: 600_000 },
    { type: "every", every_ms: 100_000 },
    { type: "at", at_ms: NOW },
  ];
  for (const trigger of triggers) expect(same(trigger)).toEqual(trigger);
});

test("a fixed hour becomes a cron expression", () => {
  const timing = { ...newTiming(NOW), days: "0", time: "18:05" };
  expect(triggerOf(timing)).toEqual({ type: "cron", expr: "5 18 * * 0" });
});

test("a one-time schedule starts an hour from now", () => {
  expect(triggerOf({ ...newTiming(NOW), kind: "once" })).toEqual({ type: "at", at_ms: NOW + 3_600_000 });
});

test("triggers are described in words", () => {
  expect(describeTrigger({ type: "cron", expr: "0 8 * * *" })).toBe("Mỗi ngày lúc 08:00");
  expect(describeTrigger({ type: "cron", expr: "30 9 * * 1", timezone: "UTC" })).toBe("Thứ hai lúc 09:30, giờ UTC");
  expect(describeTrigger({ type: "cron", expr: "0 8 1 * *" })).toBe("Theo biểu thức 0 8 1 * *");
  expect(describeTrigger({ type: "every", every_ms: 14_400_000 })).toBe("Cách 4 giờ một lần");
  expect(describeTrigger({ type: "every", every_ms: 600_000 })).toBe("Cách 10 phút một lần");
});

const schedule = {
  schedule_id: "s1",
  workspace_id: "w1",
  name: "Dọn",
  revision: 3,
  run_count: 2,
  per_run_max_turns: 5,
  mcp_servers: ["git"],
} as unknown as Schedule;

test("limits the form does not show are kept, results are not sent", () => {
  const input = toInput(schedule);
  expect(input).toMatchObject({ schedule_id: "s1", per_run_max_turns: 5, mcp_servers: ["git"] });
  expect(input).not.toHaveProperty("run_count");
  expect(input).not.toHaveProperty("per_run_max_tokens");
});

const book = { schedules: [schedule], runs: {} };

test("events change only the schedules of this project", () => {
  const next = { ...schedule, name: "Dọn dẹp" };
  expect(applyScheduleEvent(book, { type: "schedule.updated", data: next }, "w1").schedules).toEqual([next]);
  expect(applyScheduleEvent(book, { type: "schedule.updated", data: next }, "w2")).toBe(book);
  expect(applyScheduleEvent(book, { type: "schedule.removed", data: { schedule_id: "s1" } }, "w1").schedules).toEqual([]);
});

test("a schedule shows its latest run, not a late word about an older one", () => {
  const run = (run_id: string, due_at_ms: number, state: string) =>
    ({ run_id, due_at_ms, state, schedule_id: "s1", workspace_id: "w1" }) as Run;
  const old = run("r1", 1, "done");
  const latest = run("r2", 2, "running");
  expect(latestRuns([latest, old])).toEqual({ s1: latest });
  const seen = applyScheduleEvent({ ...book, runs: latestRuns([latest]) }, { type: "run.updated", data: old }, "w1");
  expect(seen.runs).toEqual({ s1: latest });
  const done = { ...latest, state: "done" } as Run;
  expect(applyScheduleEvent(seen, { type: "run.updated", data: done }, "w1").runs).toEqual({ s1: done });
});

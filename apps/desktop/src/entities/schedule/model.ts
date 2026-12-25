import type { Run, RunEvent, Schedule, ScheduleInput, ScheduleTrigger } from "@/shared/api";

const HOUR_MS = 3_600_000;

/** What the form shows of a trigger. Every field keeps its text while the user moves between kinds. */
export interface Timing {
  kind: "clock" | "every" | "once" | "cron";
  /** Cron day of week: `*`, `1-5` or one day, Sunday being 0. */
  days: string;
  /** `HH:MM`. */
  time: string;
  hours: string;
  /** `YYYY-MM-DDTHH:MM` on this computer. */
  at: string;
  expr: string;
}

export const DAYS: readonly (readonly [string, string])[] = [
  ["*", "Mỗi ngày"],
  ["1-5", "Thứ hai đến thứ sáu"],
  ["1", "Thứ hai"],
  ["2", "Thứ ba"],
  ["3", "Thứ tư"],
  ["4", "Thứ năm"],
  ["5", "Thứ sáu"],
  ["6", "Thứ bảy"],
  ["0", "Chủ nhật"],
];

const two = (value: number): string => String(value).padStart(2, "0");

const localMinute = (ms: number): string => {
  const date = new Date(ms);
  return `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}T${two(date.getHours())}:${two(date.getMinutes())}`;
};

export const newTiming = (now: number): Timing => ({
  kind: "clock",
  days: "*",
  time: "08:00",
  hours: "4",
  at: localMinute(now + HOUR_MS),
  expr: "0 8 * * *",
});

/** Reads `minute hour * * days`; undefined for any other expression. */
function clockOf(expr: string): Pick<Timing, "days" | "time"> | undefined {
  const [, minute, hour, days] = /^(\d{1,2}) (\d{1,2}) \* \* (\S+)$/.exec(expr.trim()) ?? [];
  if (minute === undefined || hour === undefined || !DAYS.some(([key]) => key === days)) return undefined;
  return { days: days as string, time: `${two(Number(hour))}:${two(Number(minute))}` };
}

export function timingOf(trigger: ScheduleTrigger, now: number): Timing {
  const base = newTiming(now);
  switch (trigger.type) {
    case "at":
      return { ...base, kind: "once", at: localMinute(trigger.at_ms) };
    case "every":
      return { ...base, kind: "every", hours: String(trigger.every_ms / HOUR_MS) };
    case "cron": {
      const clock = clockOf(trigger.expr);
      return clock
        ? { ...base, kind: "clock", ...clock, expr: trigger.expr }
        : { ...base, kind: "cron", expr: trigger.expr };
    }
  }
}

/** `old` is the trigger being edited; its time zone stays. */
export function triggerOf(timing: Timing, old?: ScheduleTrigger): ScheduleTrigger {
  const zone = old?.type === "cron" && old.timezone !== undefined ? { timezone: old.timezone } : {};
  switch (timing.kind) {
    case "once":
      return { type: "at", at_ms: new Date(timing.at).getTime() };
    case "every":
      return { type: "every", every_ms: Math.round(Number(timing.hours) * HOUR_MS) };
    case "cron":
      return { type: "cron", expr: timing.expr.trim(), ...zone };
    case "clock": {
      const [hour, minute] = timing.time.split(":").map(Number);
      return { type: "cron", expr: `${minute} ${hour} * * ${timing.days}`, ...zone };
    }
  }
}

const span = (ms: number): string =>
  ms % HOUR_MS === 0 ? `${ms / HOUR_MS} giờ` : `${new Intl.NumberFormat("vi-VN").format(ms / 60_000)} phút`;

const moment = new Intl.DateTimeFormat("vi-VN", {
  day: "2-digit",
  month: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});
export const formatMoment = (ms: number): string => moment.format(ms);

/** "Mỗi ngày lúc 08:00", "Cách 4 giờ một lần". */
export function describeTrigger(trigger: ScheduleTrigger): string {
  if (trigger.type === "at") return `Một lần, ${formatMoment(trigger.at_ms)}`;
  if (trigger.type === "every") return `Cách ${span(trigger.every_ms)} một lần`;
  const clock = clockOf(trigger.expr);
  const zone = trigger.timezone === undefined ? "" : `, giờ ${trigger.timezone}`;
  if (!clock) return `Theo biểu thức ${trigger.expr}${zone}`;
  return `${DAYS.find(([key]) => key === clock.days)?.[1]} lúc ${clock.time}${zone}`;
}

/** The part of a schedule that the user edits; what the form does not show is sent back as it was. */
export function toInput(schedule: Schedule): ScheduleInput {
  const { schedule_id, workspace_id, name, prompt, trigger, enabled, isolation, mode, policy, session_reuse } = schedule;
  const { delegate_agents, mcp_servers, model_ref, per_run_max_tokens, per_run_max_turns, per_run_timeout_ms } = schedule;
  return {
    schedule_id,
    workspace_id,
    name,
    prompt,
    trigger,
    enabled,
    isolation,
    mode,
    policy,
    session_reuse,
    delegate_agents,
    mcp_servers,
    ...(model_ref !== undefined && { model_ref }),
    ...(per_run_max_tokens !== undefined && { per_run_max_tokens }),
    ...(per_run_max_turns !== undefined && { per_run_max_turns }),
    ...(per_run_timeout_ms !== undefined && { per_run_timeout_ms }),
  };
}

export interface ScheduleBook {
  /** Newest first. */
  schedules: Schedule[];
  /** Latest run of each schedule, by its id. */
  runs: Record<string, Run>;
}

const later = (a: Run | undefined, b: Run): Run => (a && a.due_at_ms > b.due_at_ms ? a : b);

export const latestRuns = (runs: Run[]): Record<string, Run> =>
  runs.reduce<Record<string, Run>>((all, run) => ({ ...all, [run.schedule_id]: later(all[run.schedule_id], run) }), {});

export function applyScheduleEvent(book: ScheduleBook, event: RunEvent, workspaceId: string): ScheduleBook {
  switch (event.type) {
    case "schedule.removed":
      return { ...book, schedules: book.schedules.filter(({ schedule_id }) => schedule_id !== event.data.schedule_id) };
    case "schedule.updated": {
      if (event.data.workspace_id !== workspaceId) return book;
      const at = book.schedules.findIndex(({ schedule_id }) => schedule_id === event.data.schedule_id);
      return { ...book, schedules: at < 0 ? [event.data, ...book.schedules] : book.schedules.with(at, event.data) };
    }
    case "run.updated": {
      const run = event.data;
      if (run.workspace_id !== workspaceId) return book;
      return { ...book, runs: { ...book.runs, [run.schedule_id]: later(book.runs[run.schedule_id], run) } };
    }
    default:
      return book;
  }
}

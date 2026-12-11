import type { RunState, Schedule } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";

const strings = vi.manager;
export const capKeys = ["per_run_max_turns", "per_run_max_tokens", "per_run_timeout_secs"] as const;
export type Cap = typeof capKeys[number];
export type ScheduleField = Cap | "name" | "workspace_id" | "prompt" | "at" | "every" |
  "cron" | "timezone" | "isolation" | "model_ref" | "delegate_agents" | "form";
export type ScheduleErrors = Partial<Record<ScheduleField, string>>;
export type ScheduleDraft = Omit<Schedule, "trigger" | Cap> & Record<Cap, string> & {
  triggerType: Schedule["trigger"]["type"];
  at: string;
  every: string;
  cron: string;
  timezone: string;
};

function localDateTime(ms: number) {
  const date = new Date(ms);
  const adjusted = ms - date.getTimezoneOffset() * 60_000;
  return Number.isFinite(adjusted) && Math.abs(adjusted) <= 8.64e15
    ? new Date(adjusted).toISOString().slice(0, 16)
    : "";
}

export function makeScheduleDraft(schedule?: Schedule, workspaceId = ""): ScheduleDraft {
  const trigger = schedule?.trigger;
  return {
    name: schedule?.name ?? "",
    enabled: schedule?.enabled ?? true,
    paused: schedule?.paused ?? false,
    prompt: schedule?.prompt ?? "",
    workspace_id: schedule?.workspace_id ?? workspaceId,
    id: schedule?.id,
    isolation: schedule?.isolation ?? "worktree",
    mode: schedule?.mode ?? "normal",
    model_ref: schedule?.model_ref,
    delegate_agents: schedule?.delegate_agents ?? [],
    mcp_servers: schedule?.mcp_servers ?? [],
    per_run_max_turns: String(schedule?.per_run_max_turns ?? ""),
    per_run_max_tokens: String(schedule?.per_run_max_tokens ?? ""),
    per_run_timeout_secs: String(schedule?.per_run_timeout_secs ?? ""),
    triggerType: trigger?.type ?? "every",
    at: trigger?.type === "at" ? localDateTime(trigger.at_ms) : "",
    every: trigger?.type === "every" ? String(trigger.every_seconds) : "60",
    cron: trigger?.type === "cron" ? trigger.expr : "",
    timezone: trigger?.type === "cron" ? trigger.timezone ?? "" : "",
  };
}

export function validInteger(value: string, minimum = 1, maximum = Number.MAX_SAFE_INTEGER): boolean {
  const number = Number(value);
  return /^\d+$/.test(value) && Number.isSafeInteger(number) && number >= minimum && number <= maximum;
}

function validCron(expr: string): boolean {
  const fields = expr.split(/\s+/);
  const ranges: ReadonlyArray<readonly [number, number, (readonly string[])?]> = [
    [0, 59], [0, 23], [1, 31],
    [1, 12, "JAN FEB MAR APR MAY JUN JUL AUG SEP OCT NOV DEC".split(" ")],
    [0, 7, "SUN MON TUE WED THU FRI SAT".split(" ")],
  ];
  return fields.length === ranges.length && ranges.every(([min, max, names], index) => {
    function parseValue(value: string) {
      if (validInteger(value, min, max)) return Number(value);
      const named = names?.indexOf(value.toUpperCase()) ?? -1;
      return named === -1 ? NaN : min + named;
    }
    return fields[index]!.split(",").every((part) => {
      const [base, step, extra] = part.split("/");
      if (!base || extra !== undefined || (step !== undefined && !validInteger(step, 1, 0xffffffff))) return false;
      if (base === "*") return true;
      const [start, end, rest] = base.split("-");
      const first = parseValue(start ?? "");
      return rest === undefined && (end === undefined ? Number.isFinite(first) : first <= parseValue(end));
    });
  });
}

function validTimezone(zone: string) {
  if (!zone) return true;
  if (!/^[a-z][a-z0-9_+\-/]*$/i.test(zone)) return false;
  try {
    new Intl.DateTimeFormat("vi-VN", { timeZone: zone });
    return true;
  } catch {
    return false;
  }
}

export function prepareSchedule(
  draft: ScheduleDraft, sharedAvailable: boolean, originalTrigger?: Schedule["trigger"],
): { params?: MethodTypes["schedule/upsert"]["params"]; errors: ScheduleErrors } {
  const errors: ScheduleErrors = {};
  if (!draft.name.trim()) errors.name = strings.required;
  if (!draft.workspace_id) errors.workspace_id = strings.required;
  if (!draft.prompt.trim()) errors.prompt = strings.required;
  if (!sharedAvailable && draft.isolation === "shared") errors.isolation = strings.sharedUnavailable;

  let trigger: Schedule["trigger"];
  if (draft.triggerType === "at") {
    const at = Date.parse(draft.at);
    if (!Number.isSafeInteger(at) || at < 0 || localDateTime(at) !== draft.at) errors.at = strings.invalidAt;
    trigger = originalTrigger?.type === "at" && localDateTime(originalTrigger.at_ms) === draft.at
      ? originalTrigger
      : { type: "at", at_ms: at };
  } else if (draft.triggerType === "every") {
    if (!validInteger(draft.every, 60)) errors.every = strings.intervalMinimum;
    trigger = { type: "every", every_seconds: Number(draft.every) };
  } else {
    const expr = draft.cron.trim();
    const timezone = draft.timezone.trim();
    if (!validCron(expr)) errors.cron = strings.invalidCron;
    if (!validTimezone(timezone)) errors.timezone = strings.invalidTimezone;
    trigger = { type: "cron", expr, ...(timezone ? { timezone } : {}) };
  }

  const schedule: Schedule = {
    id: draft.id, name: draft.name.trim(), workspace_id: draft.workspace_id, prompt: draft.prompt,
    enabled: draft.enabled, paused: draft.paused, trigger, mode: draft.mode, isolation: draft.isolation,
    model_ref: draft.model_ref, delegate_agents: draft.delegate_agents, mcp_servers: draft.mcp_servers,
  };
  for (const key of capKeys) {
    const value = draft[key];
    if (value === "") continue;
    if (!validInteger(value)) errors[key] = strings.invalidCap;
    else schedule[key] = Number(value);
  }
  return { errors, ...(Object.keys(errors).length === 0 ? { params: { schedule } } : {}) };
}

export function rpcError(error: unknown) {
  return error instanceof RpcCallError ? error.data : undefined;
}

export function scheduleErrors(error: unknown, schedule: Schedule): ScheduleErrors {
  const data = rpcError(error);
  switch (data?.code) {
    case "acp_not_probed":
      return { delegate_agents: strings.acpNotProbed(data.agent_id) };
    case "not_found":
      // The host uses the same code for an unknown workspace, model or saved schedule ID.
      return schedule.model_ref
        ? { workspace_id: strings.unknownWorkspaceOrModel, model_ref: strings.unknownWorkspaceOrModel }
        : { workspace_id: strings.unknownWorkspace };
    case "invalid_params":
      // The wire carries no offending field for invalid_params.
      if (schedule.trigger.type === "cron" && schedule.trigger.timezone) {
        return { cron: strings.invalidCronSchedule, timezone: strings.invalidCronSchedule };
      }
      return { [schedule.trigger.type]: strings.invalidSchedule };
    default:
      return { form: strings.actionFailed };
  }
}

export async function changeSchedule(
  host: HostClient, schedule: Pick<Schedule, "paused"> & { id: string },
  action: "pause" | "run" | "remove", refresh: () => void,
) {
  const schedule_id = schedule.id;
  try {
    if (action === "pause") await host.call("schedule/pause", { schedule_id, paused: !schedule.paused });
    if (action === "remove") await host.call("schedule/remove", { schedule_id });
    const result = action === "run" ? await host.call("schedule/run_now", { schedule_id }) : undefined;
    refresh();
    return result;
  } catch (error) {
    const code = rpcError(error)?.code;
    if (code === "run_state_conflict" || code === "not_found") refresh();
    throw error;
  }
}

export async function saveSchedule(host: HostClient, draft: ScheduleDraft, shared: boolean, original?: Schedule["trigger"]) {
  const { params, errors } = prepareSchedule(draft, shared, original);
  if (!params) return { errors };
  try {
    const { schedule } = await host.call("schedule/upsert", params);
    return { schedule, errors };
  } catch (error) {
    return { errors: scheduleErrors(error, params.schedule) };
  }
}

export function runActions(state: RunState) {
  return {
    retry: state === "failed" || state === "interrupted",
    cancel: state === "queued" || state === "running" || state === "needs_approval" || state === "interrupted",
  };
}

export function changeRun(host: HostClient, run: { id: string; state: RunState }, action: keyof ReturnType<typeof runActions>) {
  if (!runActions(run.state)[action]) return;
  return action === "retry" ? host.call("run/retry", { run_id: run.id }) : host.call("run/cancel", { run_id: run.id });
}

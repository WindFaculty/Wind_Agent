import { useMemo } from "react";
import {
  defineLive,
  updateLive,
  useClient,
  useLive,
  type Caller,
  type TokenUsage,
  type UsageBudget,
  type UsageCall,
  type UsageSummaryResult,
} from "@/shared/api";

export interface Range {
  from_ms: number;
  to_ms: number;
}
const DAY_MS = 86_400_000;

/** Minutes this computer is ahead of UTC. */
export const utcOffset = (ms: number): number => -new Date(ms).getTimezoneOffset();

/** The day of `now` on this computer and the `days - 1` before it; `ago` moves the whole range back by that many days. */
export function lastDays(now: number, days: number, ago = 0): Range {
  const start = new Date(now);
  start.setHours(0, 0, 0, 0);
  start.setDate(start.getDate() - ago);
  const from = new Date(start);
  from.setDate(from.getDate() - (days - 1));
  return { from_ms: from.getTime(), to_ms: start.getTime() + DAY_MS };
}

const summaryLive = defineLive<Range, Omit<UsageSummaryResult, "watermark">, "model">({
  key: ({ from_ms, to_ms }) => `${from_ms}-${to_ms}`,
  topic: () => "model",
  load: async (client, range) => {
    const { watermark, ...data } = await client.usage.summary({ ...range, utc_offset_minutes: utcOffset(range.to_ms) });
    return { data, watermark };
  },
  reloads: (event) => event.type === "usage.recorded",
});

export function useUsage(now: number, days: number, ago = 0) {
  const { from_ms, to_ms } = lastDays(now, days, ago);
  return useLive(summaryLive, { from_ms, to_ms });
}

const budgetsLive = defineLive<null, UsageBudget[], "model">({
  key: () => "",
  topic: () => "model",
  load: async (client) => {
    // Budgets carry no watermark of their own; one taken before them misses nothing.
    const { watermark } = await client.usage.call.list({ from_ms: 0, to_ms: 0, limit: 1 });
    const { items } = await client.usage.budget.get();
    return { data: items, watermark };
  },
  reloads: (event) => event.type === "usage.recorded",
});

/** Spending limits and what is left of them. */
export const useBudgets = () => useLive(budgetsLive, null);

export interface CallFilter {
  provider_id?: string;
  ok?: boolean;
}
type CallQuery = Range & CallFilter;
export interface CallLog {
  calls: UsageCall[];
  total: number;
  next?: string;
}

const matches = (call: UsageCall, { provider_id, ok, from_ms, to_ms }: CallQuery) =>
  (provider_id === undefined || call.provider_id === provider_id) &&
  (ok === undefined || call.ok === ok) &&
  call.started_ms >= from_ms &&
  call.started_ms < to_ms;

/** Newest first. */
export const callsLive = defineLive<CallQuery, CallLog, "model">({
  key: (query) => JSON.stringify(query),
  topic: () => "model",
  load: async (client, query) => {
    const { items, total, next_cursor, watermark } = await client.usage.call.list({ ...query, limit: 50 });
    return { data: { calls: items, total, ...(next_cursor !== undefined && { next: next_cursor }) }, watermark };
  },
  apply: (log, event, query) => {
    if (event.type !== "usage.recorded" || !matches(event.data, query)) return log;
    const at = log.calls.findIndex((call) => call.call_id === event.data.call_id);
    return at < 0
      ? { ...log, calls: [event.data, ...log.calls], total: log.total + 1 }
      : { ...log, calls: log.calls.with(at, event.data) };
  },
});

export function useCalls(now: number, days: number, filter: CallFilter) {
  const client = useClient();
  const range = lastDays(now, days);
  const query: CallQuery = { from_ms: range.from_ms, to_ms: range.to_ms, ...filter };
  const key = callsLive.key(query);
  const more = useMemo(
    () => async (cursor: string) => {
      const asked = JSON.parse(key) as CallQuery;
      const { items, next_cursor } = await client.usage.call.list({ ...asked, limit: 50, cursor });
      updateLive(client, callsLive, asked, ({ calls, total }) => ({
        total,
        calls: [...calls, ...items.filter((item) => !calls.some((call) => call.call_id === item.call_id))],
        ...(next_cursor !== undefined && { next: next_cursor }),
      }));
    },
    [client, key],
  );
  return { state: useLive(callsLive, query), more };
}

export const tokenCount = (usage: TokenUsage): number => usage.input_tokens + usage.output_tokens;

export const callerName = (caller: Caller): string =>
  caller.kind === "worker"
    ? caller.name
    : { main: "Agent chính", assistant: "Trợ lý ảo", system: "Hệ thống" }[caller.kind];

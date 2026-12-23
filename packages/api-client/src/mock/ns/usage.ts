/**
 * Usage: the log of model calls, totals for the dashboard and budgets. Every
 * call added to the store is sent on topic `model` as `usage.recorded`, so the
 * dashboard and the log follow the same source as `usage.summary`.
 */
import type {
  Caller,
  ErrorCode,
  ModelRef,
  TaskKind,
  TokenUsage,
  UsageBudget,
  UsageCall,
  UsageTotals,
} from "../../generated/types";
import { invalid } from "../fail";
import { newestFirst } from "../page";
import type { Handlers } from "../server";
import type { Store } from "../state";

/** Money is kept in millionths of a dollar, so sums never drift. */
export function parseUsd(usd: string): number {
  const match = /^(\d+)(?:\.(\d{1,6}))?$/.exec(usd.trim());
  if (!match) return 0;
  const whole = Number(match[1] ?? "0");
  const fraction = Number((match[2] ?? "").padEnd(6, "0"));
  return whole * 1_000_000 + fraction;
}

export function formatUsd(micros: number): string {
  const whole = Math.floor(micros / 1_000_000);
  let fraction = String(micros % 1_000_000).padStart(6, "0").replace(/0+$/, "");
  if (fraction.length < 2) fraction = fraction.padEnd(2, "0");
  return `${whole}.${fraction}`;
}

const DAY_MS = 86_400_000;

/** Start of the day holding `ms` at the given offset east of UTC, in epoch milliseconds. */
export function dayStart(ms: number, utcOffsetMinutes = 0): number {
  const offset = utcOffsetMinutes * 60_000;
  return Math.floor((ms + offset) / DAY_MS) * DAY_MS - offset;
}

/** Tokens of a range: input, output and reasoning, as `overview.get` counts today's. */
export function tokensBetween(calls: UsageCall[], fromMs: number, toMs: number): number {
  let total = 0;
  for (const call of calls) {
    if (call.started_ms < fromMs || call.started_ms >= toMs || !call.usage) continue;
    total += call.usage.input_tokens + call.usage.output_tokens + call.usage.reasoning_tokens;
  }
  return total;
}

const zeroTokens = (): TokenUsage => ({
  input_tokens: 0,
  output_tokens: 0,
  reasoning_tokens: 0,
  cached_tokens: 0,
});

interface Accumulator {
  calls: number;
  errors: number;
  tokens: TokenUsage;
  micros: number;
}

function add(acc: Accumulator, call: UsageCall): void {
  acc.calls += 1;
  if (!call.ok) acc.errors += 1;
  if (call.usage) {
    acc.tokens.input_tokens += call.usage.input_tokens;
    acc.tokens.output_tokens += call.usage.output_tokens;
    acc.tokens.reasoning_tokens += call.usage.reasoning_tokens;
    acc.tokens.cached_tokens += call.usage.cached_tokens;
  }
  if (call.cost_usd !== undefined) acc.micros += parseUsd(call.cost_usd);
}

function totalsOf(acc: Accumulator): UsageTotals {
  return {
    calls: acc.calls,
    errors: acc.errors,
    error_rate: acc.calls === 0 ? 0 : acc.errors / acc.calls,
    tokens: acc.tokens,
    cost_usd: formatUsd(acc.micros),
  };
}

export function recordProbeCall(
  store: Store,
  providerId: string,
  ok: boolean,
  latencyMs: number,
  error?: string,
): UsageCall {
  const ended = store.now();
  const call: UsageCall = {
    call_id: store.id("call"),
    provider_id: providerId,
    model_id: "",
    caller: { kind: "system" },
    attempts: [],
    started_ms: ended - latencyMs,
    ended_ms: ended,
    duration_ms: latencyMs,
    ok,
    ...(error !== undefined && { error_code: "provider_error" as ErrorCode, error }),
  };
  store.recordUsage(call);
  return call;
}

export function seedUsage(store: Store): void {
  const now = store.now();
  const design = [...store.sessions.values()].find(
    (record) => record.session.title === "Làm lại giao diện",
  )?.session.session_id;
  const worker = (name: string): Caller => ({ kind: "worker", name });
  const ref = (provider_id: string, model_id: string): ModelRef => ({ provider_id, model_id });
  const tokens = (input: number, output: number, reasoning = 0, cached = 0): TokenUsage => ({
    input_tokens: input,
    output_tokens: output,
    reasoning_tokens: reasoning,
    cached_tokens: cached,
  });
  const addCall = (
    fields: Omit<UsageCall, "call_id"> & { task_kind?: TaskKind; session_id?: string },
  ): void => {
    store.usageCalls.push({ call_id: store.id("call"), ...fields });
  };

  addCall({
    provider_id: "anthropic",
    model_id: "claude-opus-5-6",
    protocol: "anthropic_messages",
    caller: { kind: "main" },
    task_kind: "code",
    ...(design !== undefined && { session_id: design }),
    routing: { cause: "auto", note: "Auto, mức mạnh" },
    attempts: [ref("anthropic", "claude-opus-5-6")],
    started_ms: now - 62_000,
    ended_ms: now - 61_180,
    duration_ms: 820,
    first_byte_ms: 310,
    usage: tokens(29_600, 1_400, 900, 20_000),
    cost_usd: "0.12",
    ok: true,
  });
  addCall({
    provider_id: "openrouter",
    model_id: "muse-ember-1.1",
    protocol: "openai_chat",
    caller: worker("Cây thư mục và khung xem"),
    task_kind: "edit",
    routing: { cause: "auto", note: "Auto, mức tiêu chuẩn" },
    attempts: [ref("openrouter", "muse-ember-1.1")],
    started_ms: now - 61_000,
    ended_ms: now - 58_690,
    duration_ms: 2_310,
    usage: tokens(9_100, 0, 0, 0),
    cost_usd: "0.00",
    ok: false,
    error_code: "provider_rate_limited",
    error: "Provider đang giới hạn tốc độ (HTTP 429): thử lại sau 20 giây.",
  });
  addCall({
    provider_id: "nvidia",
    model_id: "glm-5.3",
    protocol: "openai_chat",
    caller: worker("Cây thư mục và khung xem"),
    task_kind: "edit",
    routing: { cause: "failover", note: "Auto, dùng thay Muse Ember 1.1 vừa lỗi" },
    attempts: [ref("openrouter", "muse-ember-1.1"), ref("nvidia", "glm-5.3")],
    started_ms: now - 58_000,
    ended_ms: now - 56_820,
    duration_ms: 1_180,
    usage: tokens(9_100, 640, 0, 0),
    cost_usd: "0.00",
    ok: true,
  });
  addCall({
    provider_id: "nvidia",
    model_id: "deepseek-v4",
    protocol: "openai_chat",
    caller: worker("Khung chat và giọng nói"),
    task_kind: "chat",
    routing: { cause: "auto", note: "Auto, mức nhẹ" },
    attempts: [ref("nvidia", "deepseek-v4")],
    started_ms: now - 45_000,
    ended_ms: now - 43_790,
    duration_ms: 1_210,
    first_byte_ms: 280,
    usage: tokens(21_500, 1_200, 300, 18_000),
    cost_usd: "0.00",
    ok: true,
  });
  addCall({
    provider_id: "openai",
    model_id: "gpt-6.3-astra",
    protocol: "openai_responses",
    caller: worker("Khung trang và thanh bên"),
    task_kind: "code",
    routing: { cause: "auto", note: "Bạn chọn riêng cho worker này" },
    attempts: [ref("openai", "gpt-6.3-astra")],
    started_ms: now - 40_000,
    ended_ms: now - 39_060,
    duration_ms: 940,
    usage: tokens(17_400, 800, 200, 0),
    cost_usd: "0.21",
    ok: true,
  });
  addCall({
    provider_id: "gemini",
    model_id: "gemini-4-live",
    protocol: "gemini_live",
    caller: { kind: "assistant" },
    routing: { cause: "auto", note: "Model giọng nói của trợ lý" },
    attempts: [ref("gemini", "gemini-4-live")],
    started_ms: now - 30_000,
    ended_ms: now - 29_390,
    duration_ms: 610,
    usage: tokens(1_700, 400, 0, 0),
    cost_usd: "0.01",
    ok: true,
  });
  addCall({
    provider_id: "ollama",
    model_id: "tev1:4b",
    protocol: "ollama",
    caller: { kind: "system" },
    attempts: [ref("ollama", "tev1:4b")],
    started_ms: now - 120_000,
    ended_ms: now - 120_000,
    duration_ms: 0,
    ok: false,
    error_code: "provider_error",
    error: "Không kết nối được Ollama trên máy.",
  });
}

const BUDGETS: { budget: Omit<UsageBudget, "spent_usd" | "reserved_usd" | "state">; background?: boolean }[] = [
  {
    budget: { budget_id: "bdg_day", scope: "total", period: "day", limit_usd: "15.00" },
  },
  {
    budget: {
      budget_id: "bdg_openrouter",
      scope: "provider",
      provider_id: "openrouter",
      period: "month",
      limit_usd: "10.00",
    },
  },
  {
    budget: { budget_id: "bdg_background", scope: "background", period: "day", limit_usd: "5.00" },
    background: true,
  },
];

function periodStart(now: number, period: "day" | "month"): number {
  const date = new Date(now);
  return period === "day"
    ? Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate())
    : Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), 1);
}

function budgetsOf(store: Store): UsageBudget[] {
  const now = store.now();
  return BUDGETS.map(({ budget, background }) => {
    const start = periodStart(now, budget.period);
    let spent = 0;
    for (const call of store.usageCalls) {
      if (call.started_ms < start || call.started_ms > now) continue;
      if (budget.scope === "provider" && call.provider_id !== budget.provider_id) continue;
      if (background && call.caller.kind !== "worker") continue;
      if (call.cost_usd !== undefined) spent += parseUsd(call.cost_usd);
    }
    const limit = parseUsd(budget.limit_usd);
    const ratio = limit > 0 ? spent / limit : 0;
    const state = limit > 0 && spent >= limit ? "exceeded" : ratio >= 0.8 ? "warn" : "ok";
    return {
      ...budget,
      spent_usd: formatUsd(spent),
      reserved_usd: "0.00",
      state,
    };
  });
}

export const usageHandlers = {
  "usage.summary": ({ from_ms, to_ms, utc_offset_minutes }, { host }) => {
    if (to_ms < from_ms) invalid("to_ms", "to_ms phải lớn hơn hoặc bằng from_ms.");
    const offset = (utc_offset_minutes ?? 0) * 60_000;
    const calls = host.store.usageCalls.filter(
      (call) => call.started_ms >= from_ms && call.started_ms < to_ms,
    );
    const total: Accumulator = { calls: 0, errors: 0, tokens: zeroTokens(), micros: 0 };
    const days = new Map<string, Accumulator>();
    const providers = new Map<string, Accumulator>();
    const models = new Map<string, { provider_id: string; model_id: string; acc: Accumulator }>();
    const empty = (): Accumulator => ({ calls: 0, errors: 0, tokens: zeroTokens(), micros: 0 });
    const accIn = (map: Map<string, Accumulator>, key: string): Accumulator => {
      let entry = map.get(key);
      if (!entry) map.set(key, (entry = empty()));
      return entry;
    };
    for (const call of calls) {
      add(total, call);
      const day = new Date(call.started_ms + offset).toISOString().slice(0, 10);
      add(accIn(days, day), call);
      add(accIn(providers, call.provider_id), call);
      const modelKey = `${call.provider_id}/${call.model_id}`;
      let entry = models.get(modelKey);
      if (!entry) {
        entry = { provider_id: call.provider_id, model_id: call.model_id, acc: empty() };
        models.set(modelKey, entry);
      }
      add(entry.acc, call);
    }
    return {
      totals: totalsOf(total),
      days: [...days.entries()]
        .sort(([a], [b]) => a.localeCompare(b, "en"))
        .map(([day, acc]) => ({ day, totals: totalsOf(acc) })),
      providers: [...providers.entries()]
        .sort(([a], [b]) => a.localeCompare(b, "en"))
        .map(([provider_id, acc]) => ({ provider_id, totals: totalsOf(acc) })),
      models: [...models.values()]
        .sort((a, b) => `${a.provider_id}/${a.model_id}`.localeCompare(`${b.provider_id}/${b.model_id}`, "en"))
        .map(({ provider_id, model_id, acc }) => ({ provider_id, model_id, totals: totalsOf(acc) })),
      watermark: host.bus.watermark("model"),
    };
  },
  "usage.call.list": (params, { host }) => {
    if (params.to_ms < params.from_ms) invalid("to_ms", "to_ms phải lớn hơn hoặc bằng from_ms.");
    const matching = host.store.usageCalls.filter(
      (call) =>
        call.started_ms >= params.from_ms &&
        call.started_ms < params.to_ms &&
        (params.provider_id === undefined || call.provider_id === params.provider_id) &&
        (params.model_id === undefined || call.model_id === params.model_id) &&
        (params.session_id === undefined || call.session_id === params.session_id) &&
        (params.ok === undefined || call.ok === params.ok),
    );
    const page = newestFirst(matching, (call) => [call.started_ms, call.call_id], params);
    return {
      items: page.items,
      ...(page.next_cursor !== undefined && { next_cursor: page.next_cursor }),
      total: matching.length,
      errors: matching.filter((call) => !call.ok).length,
      watermark: host.bus.watermark("model"),
    };
  },
  "usage.budget.get": (_, { host }) => ({ items: budgetsOf(host.store) }),
} satisfies Handlers;

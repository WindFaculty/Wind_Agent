import { describe, expect, test } from "bun:test";

import type { UsageCall, UsageSummaryResult } from "../../src/generated/types";
import { START_MS } from "../../src/mock/clock";
import { RpcFailure, connect } from "./harness";

async function range() {
  const host = await connect();
  const now = START_MS;
  const list = host.send("usage.call.list", {
    from_ms: now - 3_600_000,
    to_ms: now + 3_600_000,
  });
  host.send("event.subscribe", { topics: [{ topic: "model", since: list.watermark }] });
  return { host, now, from_ms: now - 3_600_000, to_ms: now + 3_600_000, list };
}

describe("usage", () => {
  test("summary has totals, days, providers and models in one call", async () => {
    const { host, from_ms, to_ms } = await range();
    const summary = host.send("usage.summary", { from_ms, to_ms });
    expect(summary.totals.calls).toBe(7);
    expect(summary.totals.errors).toBe(2);
    expect(summary.totals.error_rate).toBeCloseTo(2 / 7, 6);
    expect(summary.totals.tokens).toEqual({
      input_tokens: 88_400,
      output_tokens: 4_440,
      reasoning_tokens: 1_400,
      cached_tokens: 38_000,
    });
    expect(summary.totals.cost_usd).toBe("0.34");
    expect(summary.days).toHaveLength(1);
    expect(summary.days[0]?.day).toBe("2026-12-24");
    expect(summary.days[0]?.totals.calls).toBe(7);
    expect(summary.providers.map((entry) => entry.provider_id)).toEqual([
      "anthropic",
      "gemini",
      "nvidia",
      "ollama",
      "openai",
      "openrouter",
    ]);
    const muse = summary.models.find(
      (entry) => entry.provider_id === "openrouter" && entry.model_id === "muse-ember-1.1",
    );
    expect(muse?.totals).toMatchObject({ calls: 1, errors: 1, error_rate: 1, cost_usd: "0.00" });
  });

  test("the call log filters by provider, model, session, result and time", async () => {
    const { host, from_ms, to_ms, list } = await range();
    expect(list.total).toBe(7);
    expect(list.errors).toBe(2);
    const failed = host.send("usage.call.list", {
      from_ms,
      to_ms,
      ok: false,
    });
    expect(failed.items.map((call) => call.call_id)).toHaveLength(2);
    expect(failed.items.map((call) => call.error_code).sort()).toEqual([
      "provider_error",
      "provider_rate_limited",
    ]);
    const openrouter = host.send("usage.call.list", { from_ms, to_ms, provider_id: "openrouter" });
    expect(openrouter.items).toHaveLength(1);
    expect(openrouter.items[0]).toMatchObject({
      model_id: "muse-ember-1.1",
      caller: { kind: "worker", name: "Cây thư mục và khung xem" },
      task_kind: "edit",
      routing: { cause: "auto", note: "Auto, mức tiêu chuẩn" },
      ok: false,
    });
    expect(openrouter.items[0]?.attempts).toEqual([
      { provider_id: "openrouter", model_id: "muse-ember-1.1" },
    ]);
    const nvidia = host.send("usage.call.list", { from_ms, to_ms, model_id: "glm-5.3" });
    expect(nvidia.items[0]?.routing).toEqual({
      cause: "failover",
      note: "Auto, dùng thay Muse Ember 1.1 vừa lỗi",
    });
    expect(nvidia.items[0]?.attempts).toHaveLength(2);

    const design = host
      .send("session.list", { workspace_id: "ws_mock" })
      .items.find((session) => session.title === "Làm lại giao diện");
    const bySession = host.send("usage.call.list", {
      from_ms,
      to_ms,
      session_id: design?.session_id ?? "",
    });
    expect(bySession.items).toHaveLength(1);
    expect(bySession.items[0]).toMatchObject({
      caller: { kind: "main" },
      task_kind: "code",
      routing: { cause: "auto", note: "Auto, mức mạnh" },
    });
    const narrow = host.send("usage.call.list", { from_ms: to_ms - 1_000, to_ms }) ;
    expect(narrow.total).toBe(0);
  });

  test("pages never repeat or skip a call", async () => {
    const { host, from_ms, to_ms } = await range();
    const seen: string[] = [];
    let cursor: string | undefined;
    for (let round = 0; round < 10; round++) {
      const page = host.send("usage.call.list", {
        from_ms,
        to_ms,
        limit: 2,
        ...(cursor !== undefined && { cursor }),
      });
      expect(page.total).toBe(7);
      seen.push(...page.items.map((call) => call.call_id));
      cursor = page.next_cursor;
      if (cursor === undefined) break;
    }
    expect(seen).toHaveLength(7);
    expect(new Set(seen).size).toBe(7);
  });

  test("a probe is recorded, published on topic model and counted at once", async () => {
    const { host, from_ms, to_ms } = await range();
    const tested = host.send("provider.test", { provider_id: "anthropic" });
    expect(tested.ok).toBe(true);
    const recorded = host.events
      .filter((event) => event.topic === "model" && event.type === "usage.recorded")
      .map((event) => event.data as UsageCall);
    expect(recorded).toHaveLength(1);
    expect(recorded[0]).toMatchObject({
      provider_id: "anthropic",
      caller: { kind: "system" },
      ok: true,
      duration_ms: tested.latency_ms,
    });
    const after = host.send("usage.summary", { from_ms, to_ms });
    expect(after.totals.calls).toBe(8);
    expect(after.totals.errors).toBe(2);
    const anthropic = host.send("usage.call.list", {
      from_ms,
      to_ms,
      provider_id: "anthropic",
    });
    expect(anthropic.total).toBe(2);
  });

  test("budgets follow the calls of their period and scope", async () => {
    const { host } = await range();
    const budgets = host.send("usage.budget.get", {}).items;
    expect(budgets.map((budget) => budget.budget_id)).toEqual([
      "bdg_day",
      "bdg_openrouter",
      "bdg_background",
    ]);
    expect(budgets[0]).toMatchObject({ scope: "total", spent_usd: "0.34", state: "ok" });
    expect(budgets[1]).toMatchObject({ provider_id: "openrouter", spent_usd: "0.00", state: "ok" });
    expect(budgets[2]).toMatchObject({ scope: "background", spent_usd: "0.21", state: "ok" });
    host.send("provider.test", { provider_id: "openai" });
    const grown = host.send("usage.budget.get", {}).items;
    // A probe costs nothing, so the budgets stay where they were.
    expect(grown[0]?.spent_usd).toBe("0.34");
  });

  test("a reversed range is refused", async () => {
    const { host, from_ms, to_ms } = await range();
    for (const method of ["usage.summary", "usage.call.list"] as const) {
      try {
        host.send(method, { from_ms: to_ms, to_ms: from_ms });
        throw new Error("expected invalid_params");
      } catch (error) {
        expect(error).toBeInstanceOf(RpcFailure);
        expect((error as RpcFailure).data.code).toBe("invalid_params");
      }
    }
  });

  test("day buckets follow utc_offset_minutes", async () => {
    const { host, from_ms, to_ms } = await range();
    const plain = host.send("usage.summary", { from_ms, to_ms });
    expect(plain.days.map((entry) => entry.day)).toEqual(["2026-12-24"]);
    const shifted = host.send("usage.summary", {
      from_ms,
      to_ms,
      utc_offset_minutes: -180,
    });
    expect(shifted.days.map((entry) => entry.day)).toEqual(["2026-12-23"]);
    expect(shifted.days[0]?.totals).toEqual(plain.days[0]?.totals);
    expect(shifted.totals).toEqual(plain.totals);
  });

  test("overview tokens today and usage summary share the call log", async () => {
    const host = await connect();
    const day = START_MS - 2 * 3_600_000;
    const tokensOf = (result: UsageSummaryResult) => {
      const tokens = result.totals.tokens;
      return tokens.input_tokens + tokens.output_tokens + tokens.reasoning_tokens;
    };
    const before = host.send("overview.get", {}).overview.tokens_today;
    const first = host.send("usage.summary", { from_ms: day, to_ms: day + 86_400_000 });
    expect(before).toBe(tokensOf(first));

    const session = host.newSession();
    host.startTurn(session);
    host.advance(60_000);
    const after = host.send("overview.get", {}).overview.tokens_today;
    const second = host.send("usage.summary", { from_ms: day, to_ms: day + 86_400_000 });
    expect(after).toBeGreaterThan(before);
    expect(after).toBe(tokensOf(second));
  });
});

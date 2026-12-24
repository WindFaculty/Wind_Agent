import { describe, expect, test } from "bun:test";

import type { AutoModel, Model, Provider } from "../../src/generated/types";
import { RpcFailure, connect } from "./harness";

async function subscribed() {
  const host = await connect();
  const models = host.send("model.list", {});
  const providers = host.send("provider.list", {});
  host.send("event.subscribe", {
    topics: [
      { topic: "model", since: models.watermark },
      { topic: "model" },
    ],
  });
  const eventsOf = (type: string) =>
    host.events.filter((event) => event.topic === "model" && event.type === type);
  const finish = (jobId: string) => {
    host.advance(3_000);
    const job = host.send("job.get", { job_id: jobId });
    expect(job.state).toBe("succeeded");
    return job;
  };
  return { host, models, providers, eventsOf, finish };
}

describe("models and providers", () => {
  test("the catalogue lists enabled flags, tiers and prices per provider", async () => {
    const { host, models } = await subscribed();
    expect(models.items).toHaveLength(12);
    const sonnet = models.items.find(
      (model) => model.provider_id === "openrouter" && model.model_id === "claude-sonnet",
    );
    expect(sonnet).toMatchObject({ enabled: true, tier: "standard", free: false });
    expect(sonnet?.rate_limit).toMatchObject({ rpd_used: 140, rpd_limit: 150 });
    expect(models.items.find((model) => model.model_id === "claude-haiku-5-5")?.enabled).toBe(false);
    const gemini = host.send("model.list", { provider_id: "gemini" });
    expect(gemini.items.map((model) => model.model_id)).toContain("gemini-4-live");
    expect(gemini.items.find((model) => model.model_id === "gemini-4-live")?.tier).toBe("voice");
  });

  test("turning models on and off sends model.updated and is read back", async () => {
    const { host, eventsOf } = await subscribed();
    const result = host.send("model.enabled.set", {
      provider_id: "openrouter",
      models: [
        { model_id: "claude-sonnet", enabled: false },
        { model_id: "muse-ember-1.1", enabled: false },
      ],
    });
    expect(result.items.every((model) => !model.enabled)).toBe(true);
    const updated = eventsOf("model.updated").map((event) => event.data as Model);
    expect(updated.map((model) => model.model_id)).toEqual(["claude-sonnet", "muse-ember-1.1"]);
    expect(updated.every((model) => !model.enabled)).toBe(true);
    const listed = host
      .send("model.list", { provider_id: "openrouter" })
      .items.filter((model) => !model.enabled);
    expect(listed).toHaveLength(2);
    try {
      host.send("model.enabled.set", {
        provider_id: "openrouter",
        models: [{ model_id: "khong-co", enabled: true }],
      });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
  });

  test("providers carry state, quota and a revision that guards edits", async () => {
    const { host, eventsOf } = await subscribed();
    const list = host.send("provider.list", {});
    expect(list.items.map((provider) => provider.provider_id)).toEqual([
      "anthropic",
      "openai",
      "openai-codex",
      "openrouter",
      "nvidia",
      "gemini",
      "ollama",
    ]);
    const openrouter = list.items.find((provider) => provider.provider_id === "openrouter");
    expect(openrouter).toMatchObject({
      enabled: true,
      revision: 1,
      credential_saved: true,
      quota: { used_ratio: 0.93, window: "day" },
    });
    expect(openrouter?.health.state).toBe("healthy");
    const ollama = list.items.find((provider) => provider.provider_id === "ollama");
    expect(ollama).toMatchObject({ auth: "none", credential_saved: true });

    const disabled = host.send("provider.enabled.set", { provider_id: "nvidia", enabled: false });
    expect(disabled.enabled).toBe(false);
    expect(disabled.revision).toBe(2);
    const updated = eventsOf("provider.updated").map((event) => event.data as Provider);
    expect(updated.at(-1)).toMatchObject({ provider_id: "nvidia", enabled: false, revision: 2 });
    expect(
      host.send("overview.get", {}).overview.providers_enabled,
    ).toBe(list.items.length - 1);

    try {
      host.send("provider.enabled.set", {
        provider_id: "nvidia",
        enabled: true,
        expected_revision: 1,
      });
      throw new Error("expected conflict");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("conflict");
      expect((error as RpcFailure).data.details?.current_revision).toBe(2);
    }

    const made = host.send("provider.upsert", {
      provider_id: "my-gw",
      name: "Gateway nội bộ",
      protocol: "openai_chat",
      base_url: "https://gw.example.test/v1",
      auth: "bearer",
    });
    expect(made).toMatchObject({ provider_id: "my-gw", builtin: false, revision: 1, enabled: true });
    const edited = host.send("provider.upsert", {
      provider_id: "my-gw",
      name: "Gateway nội bộ 2",
      protocol: "openai_chat",
      protocols: ["openai_responses"],
      base_url: "https://gw.example.test/v1",
      auth: "bearer",
      expected_revision: 1,
    });
    expect(edited).toMatchObject({ name: "Gateway nội bộ 2", revision: 2 });
    expect(edited.protocols).toEqual(["openai_chat", "openai_responses"]);
    expect(host.send("provider.list", {}).items.some((p) => p.provider_id === "my-gw")).toBe(true);

    try {
      host.send("provider.remove", { provider_id: "anthropic" });
      throw new Error("expected invalid_state");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_state");
    }
    host.send("provider.remove", { provider_id: "my-gw", expected_revision: 2 });
    expect(eventsOf("provider.removed")).toHaveLength(1);
    expect(host.send("provider.list", {}).items.some((p) => p.provider_id === "my-gw")).toBe(false);
  });

  test("testing a provider measures latency, records a call and follows health", async () => {
    const { host, eventsOf } = await subscribed();
    const tested = host.send("provider.test", { provider_id: "anthropic" });
    expect(tested.ok).toBe(true);
    expect(tested.latency_ms).toBeGreaterThan(0);
    const listed = host
      .send("provider.list", {})
      .items.find((provider) => provider.provider_id === "anthropic");
    expect(listed?.latency_ms).toBe(tested.latency_ms);
    expect(eventsOf("provider.updated").length).toBeGreaterThan(0);
    expect(eventsOf("usage.recorded")).toHaveLength(1);
  });

  test("keys can be set and removed without ever returning their value", async () => {
    const { host, eventsOf } = await subscribed();
    host.send("provider.upsert", {
      provider_id: "my-gw",
      name: "Gateway nội bộ",
      protocol: "openai_chat",
      base_url: "https://gw.example.test/v1",
      auth: "bearer",
    });
    expect(
      host.send("credential.status", {}).items.find((item) => item.provider_id === "my-gw")?.has_key,
    ).toBe(false);
    const prompted = host.send("credential.prompt", { provider_id: "my-gw" });
    expect(prompted).toEqual({ stored: true });
    expect(
      host.send("credential.status", {}).items.find((item) => item.provider_id === "my-gw")?.has_key,
    ).toBe(true);
    expect(
      host
        .send("provider.list", {})
        .items.find((provider) => provider.provider_id === "my-gw")?.credential_saved,
    ).toBe(true);
    expect(eventsOf("credential.changed").at(-1)?.data).toEqual({
      provider_id: "my-gw",
      has_key: true,
    });
    const deleted = host.send("credential.delete", { provider_id: "my-gw" });
    expect(deleted).toEqual({ provider_id: "my-gw", has_key: false });
    try {
      host.send("credential.prompt", { provider_id: "ollama" });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
  });

  test("an account provider signs in and out instead of storing a key", async () => {
    const { host, eventsOf } = await subscribed();
    const codex = () =>
      host.send("provider.list", {}).items.find((item) => item.provider_id === "openai-codex");
    const models = () => host.send("model.list", { provider_id: "openai-codex" }).items;
    expect(codex()).toMatchObject({ auth: "account", credential_saved: false });
    expect(models()).toEqual([]);
    expect(host.send("credential.prompt", { provider_id: "openai-codex" })).toEqual({ stored: true });
    expect(codex()?.credential_saved).toBe(true);
    expect(models().length).toBeGreaterThan(0);
    host.send("credential.delete", { provider_id: "openai-codex" });
    expect(codex()?.credential_saved).toBe(false);
    expect(models()).toEqual([]);
    expect(eventsOf("model.removed").length).toBeGreaterThan(0);
  });

  test("auto model keeps both strategies and guards updates with the revision", async () => {
    const { host, eventsOf } = await subscribed();
    const initial = host.send("model.auto.get", {});
    expect(initial).toMatchObject({ revision: 1, enabled: true, mode: "tiers" });
    expect(initial.tiers.fallback.length).toBeGreaterThan(0);
    expect(initial.rules.length).toBeGreaterThan(0);
    const next = host.send("model.auto.set", {
      expected_revision: 1,
      enabled: true,
      mode: "rules",
      tiers: initial.tiers,
      rules: [
        {
          enabled: true,
          when: { kind: "caller", caller: "assistant" },
          model_ref: { provider_id: "gemini", model_id: "gemini-4-hydrogen" },
        },
        {
          enabled: false,
          when: { kind: "contains", text: "bảo mật" },
          model_ref: { provider_id: "openai", model_id: "gpt-6.3-astra" },
        },
      ],
      otherwise: { kind: "model", model_ref: { provider_id: "nvidia", model_id: "glm-5.3" } },
      classifier: { backend: "ollama", model: "tev1:4b" },
      deadline_ms: 500,
    });
    expect(next).toMatchObject({ revision: 2, mode: "rules", deadline_ms: 500 });
    expect(next.rules).toHaveLength(2);
    expect(next.otherwise).toEqual({
      kind: "model",
      model_ref: { provider_id: "nvidia", model_id: "glm-5.3" },
    });
    expect(eventsOf("auto_model.updated").at(-1)?.data).toEqual(next as AutoModel);
    expect(host.send("model.auto.get", {})).toEqual(next as AutoModel);
    try {
      host.send("model.auto.set", {
        expected_revision: 1,
        enabled: true,
        mode: "tiers",
        tiers: initial.tiers,
        rules: [],
        otherwise: { kind: "tiers" },
        deadline_ms: 400,
      });
      throw new Error("expected conflict");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("conflict");
      expect((error as RpcFailure).data.details?.current_revision).toBe(2);
    }
  });

  test("refreshing clears stale limits and pulling adds a local model", async () => {
    const { host, eventsOf, finish } = await subscribed();
    const refreshed = finish(host.send("model.refresh", {}).job_id);
    expect(refreshed.result).toEqual({ models: 12 });
    const sonnet = host
      .send("model.list", { provider_id: "openrouter" })
      .items.find((model) => model.model_id === "claude-sonnet");
    expect(sonnet?.rate_limit).toBeUndefined();
    expect(
      eventsOf("model.updated")
        .map((event) => event.data as Model)
        .some((model) => model.model_id === "claude-sonnet" && model.rate_limit === undefined),
    ).toBe(true);

    const pulled = finish(host.send("model.local.pull", { model: "qwen3:8b" }).job_id);
    expect(pulled.result).toEqual({});
    const added = host
      .send("model.list", { provider_id: "ollama" })
      .items.find((model) => model.model_id === "qwen3:8b");
    expect(added).toMatchObject({ enabled: true, local: true, free: true });
    const status = host.send("model.local.status", {});
    expect(status.running).toBe(true);
    expect(status.loaded.map((item) => item.model)).toContain("qwen3:8b");
    expect(status.gpu?.vram_used_mib).toBeGreaterThan(4_096);
  });
});

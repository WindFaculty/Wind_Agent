/**
 * Scenarios for the `model` namespace: providers, catalogue, auto model and
 * the usage call recorded on topic `model`.
 */
import { expect } from "bun:test";

import { isApiError, type AutoModel, type ModelEvent, type ModelRef, type Provider } from "../../../src";
import type { Context, Scenario } from "../suite";

async function waitFor(condition: () => boolean, label: string): Promise<void> {
  const end = Date.now() + 10_000;
  while (!condition()) {
    if (Date.now() > end) throw new Error(`Chờ quá lâu: ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

const needs = [
  "provider.list",
  "model.list",
  "model.enabled.set",
  "provider.enabled.set",
  "model.auto.get",
  "model.auto.set",
] as const;

async function providerOf(context: Context): Promise<Provider> {
  const listed = await context.api.provider.list({});
  const provider = listed.items.find(
    (item) => item.provider_id === context.host.modelRef.provider_id,
  );
  expect(provider).toBeDefined();
  return provider as Provider;
}

const catalogueScenario: Scenario = {
  name: "model: danh sách, lọc, bật tắt provider và model qua sự kiện",
  needs: [...needs],
  async run(context) {
    const { api, host } = context;
    const provider = await providerOf(context);
    expect(typeof provider.revision).toBe("number");
    expect(provider.enabled).toBe(true);

    const listed = await api.model.list({ provider_id: provider.provider_id });
    expect(listed.items.length).toBeGreaterThan(0);
    expect(listed.items.every((item) => item.provider_id === provider.provider_id)).toBe(true);
    const model = listed.items.find((item) => item.model_id === host.modelRef.model_id);
    expect(model?.enabled).toBe(true);
    const other = await api.model.list({ provider_id: "khong-co-provider-nay" });
    expect(other.items).toEqual([]);

    const events: ModelEvent[] = [];
    await api.event.subscribe(
      [{ topic: "model", since: listed.watermark }],
      (event) => events.push(event),
      { onResync: async () => (await api.model.list({})).watermark },
    );

    const modelId = host.modelRef.model_id;
    const disabled = await api.model.enabled.set({
      provider_id: provider.provider_id,
      models: [{ model_id: modelId, enabled: false }],
    });
    const turnedOff = disabled.items.find((item) => item.model_id === modelId);
    expect(turnedOff?.enabled).toBe(false);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "model.updated" &&
            event.data.model_id === modelId &&
            !event.data.enabled,
        ),
      "model.updated tắt model",
    );
    const afterOff = await api.model.list({ provider_id: provider.provider_id });
    expect(afterOff.items.find((item) => item.model_id === modelId)?.enabled).toBe(false);

    const enabledAgain = await api.model.enabled.set({
      provider_id: provider.provider_id,
      models: [{ model_id: modelId, enabled: true }],
    });
    expect(enabledAgain.items.find((item) => item.model_id === modelId)?.enabled).toBe(true);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "model.updated" &&
            event.data.model_id === modelId &&
            event.data.enabled,
        ),
      "model.updated bật lại model",
    );

    const off = await api.provider.enabled.set({
      provider_id: provider.provider_id,
      enabled: false,
      expected_revision: provider.revision,
    });
    expect(off.enabled).toBe(false);
    expect(off.revision).not.toBe(provider.revision);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "provider.updated" &&
            event.data.provider_id === provider.provider_id &&
            !event.data.enabled,
        ),
      "provider.updated tắt provider",
    );
    let stale: unknown;
    try {
      await api.provider.enabled.set({
        provider_id: provider.provider_id,
        enabled: true,
        expected_revision: provider.revision,
      });
    } catch (error) {
      stale = error;
    }
    expect(isApiError(stale, "conflict")).toBe(true);
    if (!isApiError(stale, "conflict")) throw new Error("thiếu conflict");
    expect(stale.details?.current_revision).toBe(off.revision);
    const on = await api.provider.enabled.set({
      provider_id: provider.provider_id,
      enabled: true,
      expected_revision: off.revision,
    });
    expect(on.enabled).toBe(true);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "provider.updated" &&
            event.data.provider_id === provider.provider_id &&
            event.data.enabled,
        ),
      "provider.updated bật lại provider",
    );
  },
};

const autoScenario: Scenario = {
  name: "model: auto get/set, xung đột revision và sự kiện auto_model.updated",
  needs: ["model.auto.get", "model.auto.set"],
  async run(context) {
    const { api, host } = context;
    const before: AutoModel = await api.model.auto.get({});
    expect(typeof before.revision).toBe("number");
    expect(Array.isArray(before.tiers.light)).toBe(true);
    expect(Array.isArray(before.rules)).toBe(true);
    const modelRef: ModelRef = host.modelRef;
    const next = {
      expected_revision: before.revision,
      enabled: true,
      mode: "tiers" as const,
      tiers: { light: [modelRef], standard: [], strong: [], fallback: [] },
      rules: [],
      otherwise: { kind: "tiers" as const },
      deadline_ms: 600,
    };
    const events: ModelEvent[] = [];
    await api.event.subscribe(
      [{ topic: "model" }],
      (event) => events.push(event),
      { onResync: async () => (await api.model.list({})).watermark },
    );
    const saved = await api.model.auto.set(next);
    expect(saved.revision).not.toBe(before.revision);
    expect(saved.mode).toBe("tiers");
    expect(saved.tiers).toEqual(next.tiers);
    expect(saved.deadline_ms).toBe(600);
    await waitFor(
      () => events.some((event) => event.type === "auto_model.updated"),
      "auto_model.updated",
    );
    const event = events.find((item) => item.type === "auto_model.updated");
    expect(event?.data).toEqual(saved);
    expect(await api.model.auto.get({})).toEqual(saved);

    let conflict: unknown;
    try {
      await api.model.auto.set(next);
    } catch (error) {
      conflict = error;
    }
    expect(isApiError(conflict, "conflict")).toBe(true);
    if (!isApiError(conflict, "conflict")) throw new Error("thiếu conflict");
    expect(conflict.details?.current_revision).toBe(saved.revision);
  },
};

const usageScenario: Scenario = {
  name: "model: một lượt gọi model xong phát usage.recorded",
  needs: ["turn.start", "session.create", "session.get", "model.list"],
  host: "chat",
  async run(context) {
    const { api, host } = context;
    const listed = await api.model.list({});
    const events: ModelEvent[] = [];
    await api.event.subscribe(
      [{ topic: "model", since: listed.watermark }],
      (event) => events.push(event),
      { onResync: async () => (await api.model.list({})).watermark },
    );
    const { session } = await api.session.create({
      workspace_id: host.workspaceId,
      model_ref: host.modelRef,
    });
    await api.turn.start({
      session_id: session.session_id,
      content: [{ type: "text", text: "Chạy test giúp mình" }],
    });
    const mine = (event: ModelEvent) =>
      event.type === "usage.recorded" && event.data.session_id === session.session_id;
    await waitFor(() => events.some(mine), "usage.recorded");
    const recorded = events.find(mine);
    if (recorded?.type !== "usage.recorded") throw new Error("thiếu usage.recorded");
    expect(recorded.data.caller).toEqual({ kind: "main" });
    expect(recorded.data.ok).toBe(true);
    expect(typeof recorded.data.call_id).toBe("string");
    expect(typeof recorded.data.model_id).toBe("string");
    expect(typeof recorded.data.provider_id).toBe("string");
  },
};

const probeScenario: Scenario = {
  name: "model: thử provider, và không hỏi khóa cho provider không dùng khóa",
  needs: ["provider.list", "provider.test", "credential.prompt"],
  async run({ api, host }) {
    const { provider_id } = host.modelRef;
    const { items } = await api.provider.list({});
    const tested = await api.provider.test({ provider_id });
    expect(tested.ok).toBe(true);
    expect(tested.latency_ms).toBeGreaterThanOrEqual(0);
    const absent = { code: "not_found" };
    const provider = { provider_id: "khong-co-provider-nay" };
    await expect(api.provider.test(provider)).rejects.toMatchObject(absent);
    await expect(api.credential.prompt(provider)).rejects.toMatchObject(absent);
    for (const open of items.filter((item) => item.auth === "none")) {
      await expect(
        api.credential.prompt({ provider_id: open.provider_id }),
      ).rejects.toMatchObject({ code: "invalid_params" });
    }
  },
};

export const modelScenarios: Scenario[] = [
  catalogueScenario,
  autoScenario,
  usageScenario,
  probeScenario,
];

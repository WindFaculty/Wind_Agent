/**
 * Scenarios for `overview.get` and topic `overview`: the status numbers come
 * from the real host state, follow approvals, notifications, tokens and
 * running orchestrations, and a snapshot agrees with the events it received.
 */
import { expect } from "bun:test";

import type { Overview, OverviewEvent } from "../../../src";
import { PROMPTS, newSession, say, until, type Context, type Scenario } from "../suite";

async function waitOverview(
  events: OverviewEvent[],
  predicate: (overview: Overview) => boolean,
  label: string,
): Promise<Overview> {
  let found: Overview | undefined;
  await until(() => {
    const sent = events
      .filter((event) => event.type === "overview.updated")
      .map((event) => event.data as Overview);
    for (let index = sent.length - 1; index >= 0; index -= 1) {
      const item = sent[index] as Overview;
      if (predicate(item)) {
        found = item;
        return true;
      }
    }
    return false;
  }, label);
  return found as Overview;
}

async function followed(context: Context): Promise<{
  before: Overview;
  events: OverviewEvent[];
  wait: (predicate: (overview: Overview) => boolean, label: string) => Promise<Overview>;
}> {
  const { api } = context;
  const first = await api.overview.get({});
  const before = first.overview;
  expect(Array.isArray(before.running_sessions)).toBe(true);
  expect(before.machines.length).toBeGreaterThan(0);
  expect(before.machines[0]?.name).toBe("Máy của bạn");
  expect(before.machines[0]?.vm_id).toBeUndefined();
  for (const machine of before.machines) {
    expect(machine.name.length).toBeGreaterThan(0);
    expect(Number.isFinite(machine.cpu_ratio)).toBe(true);
    expect(machine.cpu_ratio).toBeGreaterThanOrEqual(0);
    expect(machine.cpu_ratio).toBeLessThanOrEqual(1);
    expect(machine.memory_used_mib).toBeLessThanOrEqual(machine.memory_total_mib);
  }
  expect(before.providers_healthy).toBeLessThanOrEqual(before.providers_enabled);
  expect(before.cost_today_usd).toMatch(/^\d+(\.\d+)?$/);
  const events: OverviewEvent[] = [];
  await api.event.subscribe(
    [{ topic: "overview", since: first.watermark }],
    (event) => events.push(event),
    { onResync: async () => (await api.overview.get({})).watermark },
  );
  return {
    before,
    events,
    wait: (predicate, label) => waitOverview(events, predicate, label),
  };
}

const statusScenario: Scenario = {
  name: "tổng quan: chờ duyệt, thông báo, phiên đang chạy và token trong ngày",
  needs: [
    "overview.get",
    "approval.decide",
    "notification.list",
    "session.create",
    "session.get",
    "turn.start",
  ],
  host: "approval",
  async run(context) {
    const { api } = context;
    const { before, events, wait } = await followed(context);
    const session = await newSession(context);
    await say(api, session, PROMPTS.approval);
    const waiting = await wait(
      (overview) =>
        overview.pending_approvals === before.pending_approvals + 1 &&
        overview.unread_notifications === before.unread_notifications + 1 &&
        overview.running_sessions.includes(session),
      "tổng quan lúc chờ duyệt",
    );
    expect(waiting.running_sessions).toContain(session);

    const notifications = await api.notification.list({});
    const target = notifications.items.find(
      (item) => item.target?.type === "approval" && item.target.session_id === session,
    )?.target;
    if (target?.type !== "approval") throw new Error("thiếu thông báo chờ duyệt");
    await api.approval.decide({ approval_id: target.approval_id, decision: "allow" });
    const grown = await wait(
      (overview) =>
        overview.tokens_today > before.tokens_today &&
        overview.pending_approvals === before.pending_approvals &&
        !overview.running_sessions.includes(session),
      "tổng quan sau khi duyệt xong",
    );
    expect(grown.cost_today_usd).toMatch(/^\d+(\.\d+)?$/);

    // A snapshot taken now is already among the events: nothing was only in
    // the snapshot.
    const latest = await api.overview.get({});
    await wait(
      (overview) => JSON.stringify(overview) === JSON.stringify(latest.overview),
      "tổng quan khớp ảnh chụp",
    );
    const sizes = new Set(events.map((event) => JSON.stringify(event.data).length));
    expect(sizes.size).toBeGreaterThan(0);
  },
};

const orchestrationScenario: Scenario = {
  name: "tổng quan: lần điều phối đang chạy theo sự kiện tạm dừng và tiếp tục",
  needs: [
    "overview.get",
    "orchestration.run.list",
    "orchestration.run.get",
    "orchestration.worker.pause",
    "orchestration.worker.resume",
  ],
  host: "orchestration",
  async run(context) {
    const { api, host } = context;
    const { before, wait } = await followed(context);
    const listed = await api.orchestration.run.list({ workspace_id: host.workspaceId });
    const run = listed.items[0];
    if (!run) throw new Error("host không có lần điều phối nào");
    const entry = before.orchestrations.find(
      (item) => item.orchestration_run_id === run.run_id,
    );
    expect(entry).toBeDefined();
    expect(entry).toMatchObject({
      orchestration_run_id: run.run_id,
      session_id: run.coordinator_session_id,
      workspace_id: host.workspaceId,
      title: run.objective,
    });
    expect(entry?.workers_running).toBeGreaterThanOrEqual(2);
    const snapshot = await api.orchestration.run.get({ run_id: run.run_id });
    const running = snapshot.tasks
      .flatMap((task) => task.workers)
      .filter((worker) => worker.state === "running");
    expect(running.length).toBeGreaterThanOrEqual(2);
    const worker_id = running.find((worker) => worker.runner === "internal")?.worker_id as string;
    const total = entry?.workers_running as number;

    await api.orchestration.worker.pause({ worker_id });
    await wait(
      (overview) =>
        overview.orchestrations.some(
          (item) =>
            item.orchestration_run_id === run.run_id && item.workers_running === total - 1,
        ),
      "tổng quan giảm worker đang chạy",
    );
    await api.orchestration.worker.resume({ worker_id });
    await wait(
      (overview) =>
        overview.orchestrations.some(
          (item) => item.orchestration_run_id === run.run_id && item.workers_running === total,
        ),
      "tổng quan tăng lại worker đang chạy",
    );
    const latest = await api.overview.get({});
    expect(
      latest.overview.orchestrations.some(
        (item) => item.orchestration_run_id === run.run_id && item.workers_running === total,
      ),
    ).toBe(true);
  },
};

const healthyScenario: Scenario = {
  name: "tổng quan: provider thiếu khóa không tính là khỏe",
  needs: ["overview.get", "provider.list", "provider.upsert"],
  host: "chat",
  async run({ api }) {
    const added = await api.provider.upsert({
      provider_id: "needs-key",
      name: "Cần khóa",
      protocol: "openai_chat",
      base_url: "http://127.0.0.1:1/v1",
      auth: "bearer",
    });
    expect(added.credential_saved).toBe(false);
    const listed = await api.provider.list({});
    const enabled = listed.items.filter((provider) => provider.enabled);
    const healthy = enabled.filter((provider) => {
      const hasKey = provider.auth === "none" || provider.credential_saved;
      return (
        hasKey &&
        provider.health.state !== "open" &&
        provider.health.state !== "degraded"
      );
    });
    expect(healthy.length).toBeLessThan(enabled.length);
    const overview = await api.overview.get({});
    expect(overview.overview.providers_enabled).toBe(enabled.length);
    expect(overview.overview.providers_healthy).toBe(healthy.length);
  },
};

export const overviewScenarios: Scenario[] = [statusScenario, orchestrationScenario, healthyScenario];

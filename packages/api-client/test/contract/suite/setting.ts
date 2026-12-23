/**
 * Scenarios for `setting.*` and `usage.*`: patched sections with a revision
 * guard, and the usage summary and call log after a turn.
 */
import { expect } from "bun:test";

import { isApiError, type Setting } from "../../../src";
import type { Context, Scenario } from "../suite";

const FAR_FUTURE_MS = Date.UTC(2100, 0, 1);

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitFor(condition: () => boolean, label: string): Promise<void> {
  const end = Date.now() + 10_000;
  while (!condition()) {
    if (Date.now() > end) throw new Error(`Chờ quá lâu: ${label}`);
    await sleep(10);
  }
}

async function idle(context: Context, sessionId: string): Promise<void> {
  const end = Date.now() + 10_000;
  for (;;) {
    const snapshot = await context.api.session.get({ session_id: sessionId });
    if (!snapshot.session.active_turn_id) return;
    if (Date.now() > end) throw new Error("Chờ quá lâu: phiên rảnh");
    await sleep(10);
  }
}

const settingScenario: Scenario = {
  name: "cài đặt: đọc, vá một phần, sự kiện và xung đột revision",
  needs: ["setting.get", "setting.update"],
  async run(context) {
    const { api } = context;
    const before = await api.setting.get({});
    expect(typeof before.setting.revision).toBe("number");
    expect(typeof before.watermark).toBe("object");
    const revision = before.setting.revision;

    const events: Setting[] = [];
    await api.event.subscribe(
      [{ topic: "setting", since: before.watermark }],
      (event) => events.push(event.data),
      { onResync: async () => (await api.setting.get({})).watermark },
    );

    const updated = await api.setting.update({
      expected_revision: revision,
      voice: { voice: "Kore", read_aloud: true },
    });
    expect(updated.revision).not.toBe(revision);
    expect(updated.voice).toEqual({ voice: "Kore", read_aloud: true });
    expect(updated.agent).toEqual(before.setting.agent);
    expect(updated.notification).toEqual(before.setting.notification);
    expect(updated.vm).toEqual(before.setting.vm);
    await waitFor(() => events.length > 0, "setting.updated");
    expect(events.at(-1)).toEqual(updated);
    expect((await api.setting.get({})).setting).toEqual(updated);

    let conflict: unknown;
    try {
      await api.setting.update({
        expected_revision: revision,
        voice: { voice: "Kore", read_aloud: false },
      });
    } catch (error) {
      conflict = error;
    }
    expect(isApiError(conflict, "conflict")).toBe(true);
    if (!isApiError(conflict, "conflict")) throw new Error("thiếu conflict");
    expect(conflict.details?.current_revision).toBe(updated.revision);

    let invalid: unknown;
    try {
      await api.setting.update({
        expected_revision: updated.revision,
        voice: { voice: "  ", read_aloud: false },
      });
    } catch (error) {
      invalid = error;
    }
    expect(isApiError(invalid, "invalid_params")).toBe(true);
    expect((await api.setting.get({})).setting).toEqual(updated);
  },
};

const usageScenario: Scenario = {
  name: "sử dụng: tổng hợp, nhật ký gọi và ngân sách sau một lượt",
  needs: ["usage.summary", "usage.call.list", "usage.budget.get", "turn.start", "session.get"],
  host: "chat",
  async run(context) {
    const { api, host } = context;
    const { session } = await api.session.create({
      workspace_id: host.workspaceId,
      model_ref: host.modelRef,
    });
    const sessionId = session.session_id;
    await api.turn.start({
      session_id: sessionId,
      content: [{ type: "text", text: "Chạy test giúp mình" }],
    });
    await idle(context, sessionId);
    const range = { from_ms: 0, to_ms: FAR_FUTURE_MS, session_id: sessionId };
    let listed = await api.usage.call.list(range);
    const ledgerEnd = Date.now() + 10_000;
    while (listed.total < 1) {
      if (Date.now() > ledgerEnd) throw new Error("Chờ quá lâu: call trong sổ");
      await sleep(25);
      listed = await api.usage.call.list(range);
    }
    expect(listed.total).toBeGreaterThanOrEqual(1);
    expect(listed.items.length).toBeGreaterThanOrEqual(1);
    const item = listed.items[0];
    expect(item).toBeDefined();
    expect(item?.session_id).toBe(sessionId);
    expect(item?.caller).toEqual({ kind: "main" });
    expect(item?.ok).toBe(true);
    expect(typeof item?.call_id).toBe("string");

    const summary = await api.usage.summary({
      from_ms: 0,
      to_ms: FAR_FUTURE_MS,
      utc_offset_minutes: 420,
    });
    expect(summary.totals.calls).toBeGreaterThanOrEqual(listed.total);
    expect(Array.isArray(summary.days)).toBe(true);
    expect(summary.days.length).toBeGreaterThanOrEqual(1);
    expect(summary.providers.length).toBeGreaterThanOrEqual(1);
    expect(summary.models.length).toBeGreaterThanOrEqual(1);
    expect(summary.totals.calls).toBe(
      summary.providers.reduce((sum, entry) => sum + entry.totals.calls, 0),
    );

    const budgets = await api.usage.budget.get({});
    expect(Array.isArray(budgets.items)).toBe(true);
  },
};

export const settingScenarios: Scenario[] = [settingScenario, usageScenario];

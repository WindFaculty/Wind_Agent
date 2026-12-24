/**
 * Scenarios for the `memory` namespace: entries with revisions and the upkeep
 * reports.
 */
import { expect } from "bun:test";

import { isApiError, type MemoryUpkeepReport } from "../../../src";
import { failure, type Scenario } from "../suite";

const memoryScenario: Scenario = {
  name: "ghi nhớ: thêm, sửa theo revision, xoá và dọn bộ nhớ",
  needs: [
    "memory.list",
    "memory.update",
    "memory.delete",
    "memory.undo",
    "memory.upkeep.run",
    "memory.upkeep.list",
    "setting.get",
    "setting.update",
  ],
  host: "chat",
  async run(context) {
    const { api, host } = context;
    const empty = await api.memory.list({ workspace_id: host.workspaceId });
    expect(Array.isArray(empty.items)).toBe(true);

    const added = await api.memory.update({
      scope: "user",
      text: "Người dùng thích cà phê sữa",
    });
    expect(added.scope).toBe("user");
    expect(added.text).toBe("Người dùng thích cà phê sữa");
    expect(added.source).toBe("user");
    expect(typeof added.revision).toBe("number");
    const workspaceEntry = await api.memory.update({
      scope: "workspace",
      workspace_id: host.workspaceId,
      text: "Dự án dùng Rust",
    });
    expect(workspaceEntry.scope).toBe("workspace");

    const listed = await api.memory.list({ workspace_id: host.workspaceId, mark_seen: true });
    expect(listed.items).toHaveLength(2);
    expect(listed.items.find((item) => item.memory_id === added.memory_id)?.revision).toBe(
      added.revision,
    );

    let missing: unknown;
    try {
      await api.memory.update({
        scope: "user",
        memory_id: added.memory_id,
        text: "Thiếu revision",
      });
    } catch (error) {
      missing = error;
    }
    expect(isApiError(missing, "invalid_params")).toBe(true);

    const edited = await api.memory.update({
      scope: "user",
      memory_id: added.memory_id,
      text: "Người dùng chỉ uống trà",
      expected_revision: added.revision,
    });
    expect(edited.revision).not.toBe(added.revision);
    expect(edited.text).toBe("Người dùng chỉ uống trà");

    let stale: unknown;
    try {
      await api.memory.update({
        scope: "user",
        memory_id: added.memory_id,
        text: "Bản cũ",
        expected_revision: added.revision,
      });
    } catch (error) {
      stale = error;
    }
    expect(isApiError(stale, "conflict")).toBe(true);
    if (!isApiError(stale, "conflict")) throw new Error("thiếu conflict");
    expect(stale.details?.current_revision).toBe(edited.revision);

    let noWorkspace: unknown;
    try {
      await api.memory.delete({ scope: "workspace", memory_id: added.memory_id });
    } catch (error) {
      noWorkspace = error;
    }
    expect(isApiError(noWorkspace, "invalid_params")).toBe(true);

    let staleDelete: unknown;
    try {
      await api.memory.delete({
        scope: "user",
        memory_id: added.memory_id,
        expected_revision: added.revision,
      });
    } catch (error) {
      staleDelete = error;
    }
    expect(isApiError(staleDelete, "conflict")).toBe(true);
    await api.memory.delete({
      scope: "user",
      memory_id: added.memory_id,
      expected_revision: edited.revision,
    });
    let gone: unknown;
    try {
      await api.memory.delete({ scope: "user", memory_id: added.memory_id });
    } catch (error) {
      gone = error;
    }
    expect(isApiError(gone, "not_found")).toBe(true);

    let unknownBatch: unknown;
    try {
      await api.memory.undo({ scope: "user", batch_id: "khong-co-batch" });
    } catch (error) {
      unknownBatch = error;
    }
    expect(isApiError(unknownBatch, "not_found")).toBe(true);

    const start = await api.setting.get({});
    await api.setting.update({
      expected_revision: start.setting.revision,
      memory: {
        ...start.setting.memory,
        upkeep: { ...start.setting.memory.upkeep, enabled: false },
      },
    });
    await failure(() => api.memory.upkeep.run({ scope: "user" }), "invalid_state");
    const current = await api.setting.get({});
    const updated = await api.setting.update({
      expected_revision: current.setting.revision,
      memory: {
        enabled: true,
        model_ref: host.modelRef,
        idle_after_ms: 60_000,
        upkeep: {
          enabled: true,
          schedule: "0 3 * * *",
          model_ref: host.modelRef,
          only_when_changed: false,
          max_loss_percent: 25,
        },
      },
    });
    expect(updated.memory.upkeep.enabled).toBe(true);

    const reports: MemoryUpkeepReport[] = [];
    for (let index = 0; index < 2; index += 1) {
      const job = await api.memory.upkeep.run({ scope: "user" });
      const report = await job.wait();
      expect(report.scope).toBe("user");
      expect(typeof report.upkeep_id).toBe("string");
      expect(typeof report.summary).toBe("string");
      expect(["applied", "no_changes", "skipped", "invalid_output", "failed"]).toContain(
        report.status,
      );
      expect(Array.isArray(report.diff)).toBe(true);
      reports.push(report);
    }

    const first = await api.memory.upkeep.list({ scope: "user", limit: 1 });
    expect(first.items).toHaveLength(1);
    expect(typeof first.next_cursor).toBe("string");
    const second = await api.memory.upkeep.list({
      scope: "user",
      limit: 1,
      ...(first.next_cursor !== undefined && { cursor: first.next_cursor }),
    });
    expect(second.items).toHaveLength(1);
    const ids = [first.items[0]?.upkeep_id, second.items[0]?.upkeep_id].sort();
    expect(ids).toEqual(reports.map((report) => report.upkeep_id).sort());
    expect(second.next_cursor).toBeUndefined();
    let badCursor: unknown;
    try {
      await api.memory.upkeep.list({ scope: "user", cursor: "khong-phai" });
    } catch (error) {
      badCursor = error;
    }
    expect(isApiError(badCursor, "invalid_params")).toBe(true);
  },
};

export const memoryScenarios: Scenario[] = [memoryScenario];

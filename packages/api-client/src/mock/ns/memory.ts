/**
 * Memory entries of the profile and a workspace, with their upkeep reports.
 * Changes stay in the mock host and never touch disk.
 */
import type {
  MemoryEntry,
  MemoryScope,
  MemoryUpkeepReport,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers, MockHost } from "../server";
import { currentSetting } from "./setting";

interface State {
  entries: MemoryEntry[];
  /** Newest first. */
  reports: MemoryUpkeepReport[];
  undone: Set<string>;
}

const states = new WeakMap<MockHost, State>();

function stateOf(host: MockHost): State {
  let state = states.get(host);
  if (!state) {
    state = { entries: [], reports: [], undone: new Set() };
    states.set(host, state);
  }
  return state;
}

const copy = (entry: MemoryEntry): MemoryEntry => ({ ...entry });

const view = (state: State): MemoryEntry[] => state.entries.map(copy);

const requireWorkspace = (scope: MemoryScope, workspaceId: string | undefined): void => {
  if (scope === "workspace" && !workspaceId) {
    invalid("workspace_id", "Cần workspace_id cho ghi nhớ của workspace.");
  }
};

export const memoryHandlers = {
  "memory.list": ({ mark_seen }, { host }) => {
    const state = stateOf(host);
    const items = view(state);
    if (mark_seen) {
      for (const entry of state.entries) entry.is_new = false;
    }
    return { items };
  },
  "memory.update": ({ scope, workspace_id, memory_id, text, expected_revision }, { host }) => {
    requireWorkspace(scope, workspace_id);
    const state = stateOf(host);
    const clean = text.trim();
    if (!clean) invalid("text", "Nội dung ghi nhớ không được để trống.");
    const now = host.store.now();
    if (memory_id !== undefined) {
      if (expected_revision === undefined) {
        invalid("expected_revision", "Cần expected_revision khi sửa mục ghi nhớ.");
      }
      const existing = state.entries.find(
        (entry) => entry.memory_id === memory_id && entry.scope === scope,
      );
      if (!existing) fail("not_found", "Không tìm thấy mục ghi nhớ này.");
      if (existing.revision !== expected_revision) {
        fail("conflict", "Mục ghi nhớ đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.", {
          current_revision: existing.revision,
        });
      }
      existing.text = clean;
      existing.updated_ms = now;
      existing.revision += 1;
      return copy(existing);
    }
    const entry: MemoryEntry = {
      memory_id: host.store.id("mem"),
      scope,
      text: clean,
      source: "user",
      is_new: false,
      created_ms: now,
      updated_ms: now,
      revision: 1,
    };
    state.entries.push(entry);
    return copy(entry);
  },
  "memory.delete": ({ scope, workspace_id, memory_id, expected_revision }, { host }) => {
    requireWorkspace(scope, workspace_id);
    const state = stateOf(host);
    const at = state.entries.findIndex(
      (entry) => entry.memory_id === memory_id && entry.scope === scope,
    );
    if (at < 0) fail("not_found", "Không tìm thấy mục ghi nhớ này.");
    const existing = state.entries[at] as MemoryEntry;
    if (expected_revision !== undefined && existing.revision !== expected_revision) {
      fail("conflict", "Mục ghi nhớ đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.", {
        current_revision: existing.revision,
      });
    }
    state.entries.splice(at, 1);
    return {};
  },
  "memory.undo": ({ batch_id }, { host }) => {
    const state = stateOf(host);
    if (!batch_id.trim() || batch_id.includes("..")) {
      fail("not_found", "Không tìm thấy lô thay đổi này.");
    }
    if (!state.undone.has(batch_id)) fail("not_found", "Không tìm thấy lô thay đổi này.");
    return { undone: false, conflicts: [] };
  },
  "memory.upkeep.run": (params, { host }) => {
    requireWorkspace(params.scope, params.workspace_id);
    const { memory } = currentSetting(host.store);
    if (!memory.enabled || !memory.upkeep.enabled) {
      fail("invalid_state", "Dọn bộ nhớ đang tắt. Hãy bật trong Cài đặt rồi chạy lại.");
    }
    const state = stateOf(host);
    const job_id = host.jobs.start("memory.upkeep.run", "Chạy dọn bộ nhớ", () => {
      const report: MemoryUpkeepReport = {
        upkeep_id: host.store.id("upk"),
        created_ms: host.store.now(),
        scope: params.scope,
        ...(params.workspace_id !== undefined && { workspace_id: params.workspace_id }),
        status: "no_changes",
        summary: "Không có thay đổi nào cần dọn.",
        diff: [],
        skipped: [],
        undone: false,
      };
      state.reports.unshift(report);
      return { ...report };
    });
    return { job_id };
  },
  "memory.upkeep.list": ({ scope, workspace_id, cursor, limit }, { host }) => {
    const state = stateOf(host);
    const matches = state.reports.filter(
      (report) =>
        (scope === undefined || report.scope === scope) &&
        (workspace_id === undefined || report.workspace_id === workspace_id),
    );
    const size = Math.min(Math.max(limit ?? 20, 1), 50);
    let start = 0;
    if (cursor !== undefined) {
      const at = matches.findIndex((report) => report.upkeep_id === cursor);
      if (at < 0) invalid("cursor", "Vị trí trong danh sách không hợp lệ.");
      start = at + 1;
    }
    const items = matches.slice(start, start + size).map((report) => ({ ...report }));
    const next = start + size < matches.length ? items.at(-1)?.upkeep_id : undefined;
    return { items, ...(next !== undefined && { next_cursor: next }) };
  },
} satisfies Handlers;

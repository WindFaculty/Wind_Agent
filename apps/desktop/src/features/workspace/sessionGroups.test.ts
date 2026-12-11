import { expect, test } from "bun:test";
import type { SessionSummary } from "../../generated/protocol";
import { createSessionStore, type SessionRecord } from "../../state/sessionStore";
import {
  excerpt,
  groupSessions,
  relativeTime,
  sessionsLoadingLabel,
  sessionStatus,
  sessionTitle,
} from "./sessionGroups";

const MODEL = { provider_id: "mock", model_id: "mock-1" };

function summary(
  id: string,
  updatedMs: number,
  title?: string,
  lastState?: SessionSummary["last_turn_state"],
): SessionSummary {
  return {
    session_id: id,
    workspace_id: "ws-1",
    updated_ms: updatedMs,
    ...(title === undefined ? {} : { title }),
    ...(lastState === undefined ? {} : { last_turn_state: lastState }),
  };
}

function record(id: string, prompt: string, childSessionId?: string): SessionRecord {
  const store = createSessionStore();
  store.getState().ingest(id, 1, { type: "turn_started", turn_id: `t-${id}`, model_ref: MODEL });
  store.getState().ingest(id, 2, {
    type: "user_message",
    item_id: `u-${id}`,
    content: [{ type: "text", text: prompt }],
  });
  if (childSessionId) {
    store.getState().ingest(id, 3, {
      type: "subagent_started",
      child_session_id: childSessionId,
      agent: "internal",
      task: "Việc con",
    });
  }
  return store.getState().sessions[id] as SessionRecord;
}

test("auto title uses the title, then the first prompt excerpt, then the fallback", () => {
  const today = Date.now();
  const withPrompt = record("s1", "  Sửa lỗi build ở phần đọc cấu hình workspace và thêm kiểm thử cho trường hợp thiếu tệp.  ");
  expect(sessionTitle(summary("s1", today), withPrompt)).toBe(
    excerpt("  Sửa lỗi build ở phần đọc cấu hình workspace và thêm kiểm thử cho trường hợp thiếu tệp.  "),
  );
  expect(sessionTitle(summary("s1", today, "Tên thật"), withPrompt)).toBe("Tên thật");
  expect(sessionTitle(summary("s2", today), undefined)).toBe("Phiên mới");
});

test("sessions group by today, 7 days and older", () => {
  const now = new Date(2026, 11, 8, 12, 0, 0).getTime();
  const day = 24 * 60 * 60 * 1000;
  const groups = groupSessions(
    [
      summary("today", now - 60_000),
      summary("week", now - 2 * day),
      summary("old", now - 10 * day),
    ],
    {},
    now,
  );
  expect(groups.map((group) => group.key)).toEqual(["today", "last7", "older"]);
  expect(groups[0]?.rows.map((row) => row.session.session_id)).toEqual(["today"]);
  expect(groups[1]?.rows[0]?.session.session_id).toBe("week");
  expect(groups[2]?.rows[0]?.session.session_id).toBe("old");
  expect(groups[0]?.label).toBe("Hôm nay");
});

test("child sessions nest under their parent and are not repeated at the root", () => {
  const now = new Date(2026, 11, 8, 12, 0, 0).getTime();
  const parent = record("parent", "Việc cha", "child");
  const groups = groupSessions(
    [
      summary("child", now - 1_000),
      summary("parent", now - 60_000),
    ],
    { parent, child: record("child", "Việc con") },
    now,
  );
  expect(groups.length).toBe(1);
  expect(groups[0]?.rows.map((row) => [row.session.session_id, row.depth])).toEqual([
    ["parent", 0],
    ["child", 1],
  ]);
});

test("status prefers a pending permission, then a running turn, then the last turn state", () => {
  const base = summary("s1", Date.now());
  const running = record("s1", "Chạy");
  expect(sessionStatus(base, running)).toBe("running");
  expect(sessionStatus({ ...base, last_turn_state: "failed" }, undefined)).toBe("failed");
  expect(sessionStatus({ ...base, last_turn_state: "interrupted" }, undefined)).toBe(
    "interrupted",
  );
  expect(sessionStatus(base, undefined)).toBe("done");
});

test("relative time formats recent values and falls back to a date", () => {
  const now = new Date(2026, 11, 8, 12, 0, 0).getTime();
  expect(relativeTime(now - 10_000, now)).toBe("Vừa xong");
  expect(relativeTime(now - 5 * 60_000, now)).toBe("5 phút trước");
  expect(relativeTime(now - 3 * 60 * 60_000, now)).toBe("3 giờ trước");
  expect(relativeTime(now - 20 * 24 * 60 * 60_000, now)).toMatch(/\d/);
});

test("sessionsLoadingLabel reuses host index progress while index is rebuilding", () => {
  expect(sessionsLoadingLabel({ state: "rebuilding", progress: 0 }, true, false)).toBe(
    "Đang dựng chỉ mục phiên (0%)…",
  );
  expect(sessionsLoadingLabel({ state: "running", progress: 42 }, false, false)).toBe(
    "Đang dựng chỉ mục phiên (42%)…",
  );
  expect(sessionsLoadingLabel({ state: "ready", progress: 100 }, true, false)).toBe(
    "Đang tải danh sách phiên…",
  );
  expect(sessionsLoadingLabel({ state: "ready", progress: 100 }, false, false)).toBeNull();
});

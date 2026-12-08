import { expect, test } from "bun:test";
import type { ChangeSetSummary, SessionSummary } from "../../generated/protocol";
import { createSessionStore, type SessionRecord } from "../../state/sessionStore";
import { groupReviewSummaries, reviewTurnTitle } from "./reviewGroups";

function changeset(
  id: string,
  sessionId: string,
  turnId: string,
  createdMs: number,
  source: ChangeSetSummary["source"] = "agent",
): ChangeSetSummary {
  return {
    changeset_id: id,
    workspace_id: "ws-1",
    session_id: sessionId,
    turn_id: turnId,
    source,
    status: "applied",
    review_state: "unreviewed",
    created_ms: createdMs,
    files: 2,
    added: 10,
    removed: 3,
  };
}

function record(id: string, turnId: string, prompt: string): SessionRecord {
  const store = createSessionStore();
  store.getState().ingest(id, 1, {
    type: "turn_started",
    turn_id: turnId,
    model_ref: { provider_id: "p", model_id: "m" },
  });
  store.getState().ingest(id, 2, {
    type: "user_message",
    item_id: "u1",
    content: [{ type: "text", text: prompt }],
  });
  return store.getState().sessions[id] as SessionRecord;
}

test("review summaries group by session and turn with a prompt title", () => {
  const sessions: SessionSummary[] = [
    { session_id: "s1", workspace_id: "ws-1", title: "Sửa build", updated_ms: 1 },
    { session_id: "s2", workspace_id: "ws-1", updated_ms: 1 },
  ];
  const records = {
    s1: record("s1", "t1", "Sửa lỗi build và chạy lại kiểm thử toàn bộ dự án."),
  };
  const groups = groupReviewSummaries(
    [
      changeset("cs-1", "s1", "t1", 100),
      changeset("cs-2", "s1", "t1", 200, "subagent"),
      changeset("cs-3", "s1", "t2", 300),
    ],
    sessions,
    records,
  );
  expect(groups.length).toBe(1);
  expect(groups[0]?.title).toBe("Sửa build");
  expect(groups[0]?.turns.map((turn) => turn.turnId)).toEqual(["t2", "t1"]);
  const first = groups[0]?.turns[1];
  expect(first?.title).toContain("Sửa lỗi build");
  expect(first?.sources).toEqual(["Agent con", "Agent"]);
  expect(first?.changesets.map((entry) => entry.changeset_id)).toEqual(["cs-2", "cs-1"]);
});

test("unknown sessions and turns get readable fallbacks", () => {
  const groups = groupReviewSummaries([changeset("cs-1", "s9", "t9", 1)], [], {});
  expect(groups[0]?.title).toBe("Phiên không rõ");
  expect(groups[0]?.turns[0]?.title).toBe("Thay đổi chưa rõ nội dung");
});

test("review turn titles are prompt excerpts, never raw ids", () => {
  const records = {
    s1: record("s1", "t1", "Sửa lỗi build và chạy lại kiểm thử toàn bộ dự án."),
  };
  expect(reviewTurnTitle(records.s1, "t1")).toBe(
    "Sửa lỗi build và chạy lại kiểm thử toàn bộ dự án.",
  );
  expect(reviewTurnTitle(records.s1, "turn-unknown")).toBe("Thay đổi chưa rõ nội dung");
  expect(reviewTurnTitle(records.s1, undefined)).toBe("Thay đổi chưa rõ nội dung");
  expect(reviewTurnTitle(undefined, "t1")).toBe("Thay đổi chưa rõ nội dung");
});

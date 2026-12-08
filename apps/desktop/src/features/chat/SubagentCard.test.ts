import { expect, test } from "bun:test";
import { createSessionStore } from "../../state/sessionStore";
import { subagentDurationLabel } from "./SubagentCard";

test("replayed sub-agent events keep a non-zero duration", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "subagent_started",
    child_session_id: "child-1",
    agent: "internal",
    task: "rà soát",
    started_ms: 1_000,
  });
  store.getState().ingest("s1", 2, {
    type: "subagent_finished",
    child_session_id: "child-1",
    status: "completed",
    summary_item_id: "child-msg",
    finished_ms: 61_000,
  });

  const subagent = store.getState().sessions.s1?.items["subagent-child-1"]?.subagent;
  expect(subagent?.startedAt).toBe(1_000);
  expect(subagent?.finishedAt).toBe(61_000);
  expect(subagent ? subagentDurationLabel(subagent) : null).toBe("60 giây");
});

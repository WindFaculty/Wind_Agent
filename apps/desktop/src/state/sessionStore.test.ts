import { expect, test } from "bun:test";
import type { SessionItem, SessionLoadResult } from "../generated/protocol";
import { createSessionStore, safetyCounts } from "./sessionStore";

const MODEL = { provider_id: "mock", model_id: "mock-1" };

function item(seq: number, update: SessionItem["update"]): SessionItem {
  return { seq, update };
}

function loaderFrom(items: SessionItem[], calls: number[]) {
  return async (afterSeq: number): Promise<SessionLoadResult> => {
    calls.push(afterSeq);
    return { items: items.filter((entry) => entry.seq > afterSeq), has_more_before: false };
  };
}

async function settled(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

test("duplicate seq is ignored and items stay keyed by item_id", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 1, {
    type: "user_message",
    item_id: "u1",
    content: [{ type: "text", text: "duplicate" }],
  });
  store.getState().ingest("s1", 2, {
    type: "user_message",
    item_id: "u1",
    content: [{ type: "text", text: "lần đầu" }],
  });

  const session = store.getState().sessions.s1;
  expect(session?.nextSeq).toBe(3);
  expect(Object.keys(session?.items ?? {})).toEqual(["u1"]);
  expect(session?.turns[0]?.itemIds).toEqual(["u1"]);
  expect(session?.items.u1?.content).toEqual([{ type: "text", text: "lần đầu" }]);
});

test("system user_message notifications map to system_note instead of human user items", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 2, {
    type: "user_message",
    item_id: "nudge-1",
    content: [{ type: "text", text: "Your last reply was empty or cut off." }],
    system: true,
  });
  const item = store.getState().sessions.s1?.items["nudge-1"];
  expect(item?.kind).toBe("system_note");
});

test("a seq gap buffers the event and resyncs with session/load(after_seq)", async () => {
  const store = createSessionStore();
  const calls: number[] = [];
  const loader = loaderFrom(
    [
      item(2, {
        type: "user_message",
        item_id: "u2",
        content: [{ type: "text", text: "bù" }],
      }),
    ],
    calls,
  );

  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest(
    "s1",
    3,
    {
      type: "user_message",
      item_id: "u3",
      content: [{ type: "text", text: "sau khoảng trống" }],
    },
    loader,
  );

  await settled();

  const session = store.getState().sessions.s1;
  expect(calls).toEqual([1]);
  expect(session?.nextSeq).toBe(4);
  expect(session?.turns[0]?.itemIds).toEqual(["u2", "u3"]);
  expect(Object.keys(session?.items ?? {})).toEqual(["u2", "u3"]);
});

test("notifications arriving before the prompt response are kept", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 2, {
    type: "agent_message_chunk",
    item_id: "a1",
    text: "Xin ",
  });
  store.getState().ingest("s1", 3, {
    type: "agent_message_chunk",
    item_id: "a1",
    text: "chào",
  });

  // The prompt response has not arrived yet; the events are already in state.
  store.getState().flushStreaming("s1");
  expect(store.getState().sessions.s1?.items.a1?.text).toBe("Xin chào");

  store.getState().ingest("s1", 4, { type: "item_completed", item_id: "a1", kind: "message" });
  expect(store.getState().sessions.s1?.nextSeq).toBe(5);
  expect(store.getState().sessions.s1?.items.a1?.complete).toBe(true);
});

test("history loads the newest page first and prepends older pages with before_seq", async () => {
  const store = createSessionStore();
  const beforeCalls: (number | undefined)[] = [];
  const loader = async (beforeSeq?: number): Promise<SessionLoadResult> => {
    beforeCalls.push(beforeSeq);
    if (beforeSeq === undefined) {
      return {
        items: [
          item(4, { type: "turn_started", turn_id: "t2", model_ref: MODEL }),
          item(5, {
            type: "user_message",
            item_id: "u2",
            content: [{ type: "text", text: "mới" }],
          }),
          item(6, { type: "agent_message_chunk", item_id: "a2", text: "trả lời" }),
        ],
        has_more_before: true,
      };
    }
    return {
      items: [
        item(1, { type: "turn_started", turn_id: "t1", model_ref: MODEL }),
        item(2, {
          type: "user_message",
          item_id: "u1",
          content: [{ type: "text", text: "cũ" }],
        }),
        item(3, { type: "agent_message_chunk", item_id: "a1", text: "cũ hơn" }),
      ],
      has_more_before: false,
    };
  };

  await store.getState().loadHistory("s1", loader);
  let session = store.getState().sessions.s1;
  expect(beforeCalls).toEqual([undefined]);
  expect(session?.hasMoreBefore).toBe(true);
  expect(session?.oldestSeq).toBe(4);
  expect(session?.turns.map((turn) => turn.turnId)).toEqual(["t2"]);

  await store.getState().loadMore("s1", loader);
  session = store.getState().sessions.s1;
  expect(beforeCalls).toEqual([undefined, 4]);
  expect(session?.hasMoreBefore).toBe(false);
  expect(session?.turns.map((turn) => turn.turnId)).toEqual(["t1", "t2"]);
  expect(session?.turns[0]?.itemIds).toEqual(["u1", "a1"]);
  expect(session?.turns[1]?.itemIds).toEqual(["u2", "a2"]);
  expect(store.getState().sessions.s1?.items.u2?.content).toEqual([
    { type: "text", text: "mới" },
  ]);
});

test("a newest page that starts mid-turn adopts the real turn id from older history", async () => {
  const store = createSessionStore();
  const newest = async (): Promise<SessionLoadResult> => ({
    items: [item(5, { type: "agent_message_chunk", item_id: "a1", text: "giữa lượt" })],
    has_more_before: true,
  });
  const older = async (_beforeSeq?: number): Promise<SessionLoadResult> => ({
    items: [
      item(1, { type: "turn_started", turn_id: "t1", model_ref: MODEL }),
      item(2, {
        type: "user_message",
        item_id: "u1",
        content: [{ type: "text", text: "bắt đầu" }],
      }),
    ],
    has_more_before: false,
  });

  await store.getState().loadHistory("s1", newest);
  expect(store.getState().sessions.s1?.turns[0]?.synthetic).toBe(true);
  await store.getState().loadMore("s1", older);
  const session = store.getState().sessions.s1;
  expect(session?.turns).toHaveLength(1);
  expect(session?.turns[0]?.turnId).toBe("t1");
  expect(session?.turns[0]?.synthetic).toBe(false);
  expect(session?.turns[0]?.itemIds).toEqual(["u1", "a1"]);
  expect(session?.currentTurnId).toBe("t1");
  store.getState().flushStreaming("s1");
  expect(store.getState().sessions.s1?.items.a1?.text).toBe("giữa lượt");
});

test("streaming chunks are batched per item until flush", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  for (let seq = 2; seq <= 6; seq += 1) {
    store.getState().ingest("s1", seq, {
      type: "agent_message_chunk",
      item_id: "a1",
      text: `${seq} `,
    });
  }
  expect(store.getState().sessions.s1?.items.a1).toBeUndefined();
  store.getState().flushStreaming();
  expect(store.getState().sessions.s1?.items.a1?.text).toBe("2 3 4 5 6 ");
});

test("subagent card is created once and finished with the child status", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 2, {
    type: "subagent_started",
    child_session_id: "child-1",
    agent: "codex",
    version: "0.48.2",
    task: "rà soát",
  });
  store.getState().ingest("s1", 3, {
    type: "subagent_finished",
    child_session_id: "child-1",
    status: "completed",
    summary_item_id: "child-msg",
  });

  const session = store.getState().sessions.s1;
  const card = session?.items["subagent-child-1"];
  expect(card?.kind).toBe("subagent");
  expect(card?.complete).toBe(true);
  expect(card?.subagent?.version).toBe("0.48.2");
  expect(card?.subagent?.status).toBe("completed");
  expect(card?.subagent?.summaryItemId).toBe("child-msg");
  expect(session?.turns[0]?.itemIds).toEqual(["subagent-child-1"]);
});

test("safety_verdict giữ thứ tự phán quyết trên đúng lượt khi phát lại", () => {
  const store = createSessionStore();
  const ingest = store.getState().ingest;
  ingest("s1", 1, { type: "turn_started", turn_id: "t1", model_ref: MODEL });
  const entry = {
    type: "safety_verdict", turn_id: "t1", tool_call_id: "tc-1", tool: "run_command",
    verdict: "allow", category: "dev", summary: "cargo test", reason: "Đúng phạm vi",
    model: "test", backend: "local", latency_ms: 23, cached: false, fail_closed: false,
  } as const;
  ingest("s1", 2, entry);
  ingest("s1", 2, entry);
  ingest("s1", 3, { ...entry, verdict: "block", fail_closed: true });
  ingest("s1", 4, { type: "turn_started", turn_id: "t2", model_ref: MODEL });
  ingest("s1", 5, { ...entry, turn_id: "t2", p_block: "0.01" });
  expect(safetyCounts(store.getState().sessions.s1)).toEqual({ allow: 2, block: 1 });
  expect(safetyCounts(store.getState().sessions.s2)).toEqual({ allow: 0, block: 0 });
  expect(store.getState().sessions.s1?.turns[0]?.safetyVerdicts?.map((v) => v.verdict)).toEqual(["allow", "block"]);
});

test("routing_decided lands on its turn and browser_step is appended per session", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 2, {
    type: "routing_decided",
    turn_id: "t1",
    chosen: { provider_id: "openrouter", model_id: "flint" },
    cause: "auto",
    tier: "standard",
    source: "deterministic",
    latency_ms: 12,
  });
  store.getState().ingest("s1", 3, {
    type: "browser_step",
    tool_call_id: "tc-1",
    run_id: "run-1",
    step: 1,
    action: "click",
    target: "#submit",
    url: "https://example.com",
    ok: true,
  });

  const session = store.getState().sessions.s1;
  expect(session?.turns[0]?.routing?.chosen).toEqual({
    provider_id: "openrouter",
    model_id: "flint",
  });
  expect(session?.turns[0]?.routing?.tier).toBe("standard");
  expect(session?.browserSteps).toHaveLength(1);
  expect(session?.browserSteps[0]?.seq).toBe(3);
  expect(session?.browserSteps[0]?.step.action).toBe("click");
});

test("model_call_retrying records retry metadata on the active call and clears once streaming resumes", () => {
  const store = createSessionStore();
  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 2, {
    type: "model_call_started",
    call_id: "c1",
    provider_id: "nvidia",
    model_id: "minimaxai/minimax-m3.1-flash",
    protocol: "openai_chat",
  });
  store.getState().ingest("s1", 3, {
    type: "model_call_retrying",
    call_id: "c1",
    provider_id: "nvidia",
    model_id: "minimaxai/minimax-m3.1-flash",
    attempt: 2,
    max_attempts: 2,
    delay_ms: 5000,
    reason: "Hết thời gian chờ phản hồi",
  });

  expect(store.getState().sessions.s1?.turns[0]?.calls[0]?.retry).toEqual({
    attempt: 2,
    maxAttempts: 2,
    delayMs: 5000,
    reason: "Hết thời gian chờ phản hồi",
  });

  store.getState().ingest("s1", 4, {
    type: "agent_message_chunk",
    item_id: "m1",
    text: "Xin chào",
  });
  store.getState().flushStreaming("s1");

  expect(store.getState().sessions.s1?.turns[0]?.calls[0]?.retry).toBeUndefined();
});



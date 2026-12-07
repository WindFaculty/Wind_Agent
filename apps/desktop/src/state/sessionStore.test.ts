import { expect, test } from "bun:test";
import type { SessionItem, SessionLoadResult } from "../generated/protocol";
import { createSessionStore } from "./sessionStore";

const MODEL = { provider_id: "mock", model_id: "mock-1" };

function item(seq: number, update: SessionItem["update"]): SessionItem {
  return { seq, update };
}

function loaderFrom(items: SessionItem[], calls: number[]) {
  return async (afterSeq: number): Promise<SessionLoadResult> => {
    calls.push(afterSeq);
    return { items: items.filter((entry) => entry.seq > afterSeq) };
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

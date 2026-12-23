import { expect, test } from "bun:test";

import { applySessionEvent, sessionView } from "../src";
import type { Item, SessionEvent } from "../src/generated/types";

const item: Item = { item_id: "i", complete: false, body: { type: "assistant_message", text: "a", spoken: false } };

function start() {
  return sessionView({
    session: {
      session_id: "s",
      workspace_id: "w",
      mode: "normal",
      execution: "host",
      permission: "ask_risky",
      created_ms: 0,
      updated_ms: 0,
      model_ref: { provider_id: "p", model_id: "m" },
    },
    items: [item],
    turns: [],
    todos: [],
    watermark: { epoch: "a", seq: 0 },
  });
}

test("applies events without changing the input", () => {
  const view = start();
  const before = structuredClone(view);
  const events: SessionEvent[] = [
    { type: "item.text", data: { item_id: "i", text: "b" } },
    { type: "item.added", data: { ...item, item_id: "j" } },
    { type: "item.updated", data: { ...item, item_id: "j", complete: true } },
    { type: "todo.updated", data: { todos: [{ done: false, text: "t" }] } },
    { type: "item.removed", data: { item_ids: ["j"] } },
  ];
  const after = events.reduce(applySessionEvent, view);
  expect(view).toEqual(before);
  expect(after.items).toEqual([{ ...item, body: { type: "assistant_message", text: "ab", spoken: false } }]);
  expect(after.todos).toHaveLength(1);
});

test("ignores what it cannot place", () => {
  const view = start();
  expect(applySessionEvent(view, { type: "item.text", data: { item_id: "x", text: "b" } })).toBe(view);
  expect(applySessionEvent(view, { type: "item.updated", data: { ...item, item_id: "x" } })).toBe(view);
  // A type added by a newer host.
  expect(applySessionEvent(view, { type: "new.kind" } as unknown as SessionEvent)).toBe(view);
});

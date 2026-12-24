import { expect, test } from "bun:test";
import type { ContentBlock, Item } from "@/shared/api";
import { unread, type Queued } from "./queue";

const text = (value: string): ContentBlock[] => [{ type: "text", text: value }];
const said = (item_id: string, value: string): Item => ({
  item_id,
  complete: true,
  body: { type: "user_message", content: text(value), origin: "user", spoken: false },
});
const queued = (id: string, value: string, after = "1"): Queued => ({ id, turnId: "t", content: text(value), after });

test("a message waits until it appears in the history", () => {
  const queue = [queued("a", "nhanh lên")];
  expect(unread(queue, [said("1", "làm đi")])).toEqual(queue);
  expect(unread(queue, [said("1", "làm đi"), said("2", "nhanh lên")])).toEqual([]);
});

test("the same words said earlier do not count as read", () => {
  const queue = [queued("a", "tiếp")];
  expect(unread(queue, [said("0", "tiếp"), said("1", "tiếp")])).toEqual(queue);
});

test("two equal messages need two entries", () => {
  const queue = [queued("a", "tiếp"), queued("b", "tiếp")];
  expect(unread(queue, [said("1", "x"), said("2", "tiếp")]).map(({ id }) => id)).toEqual(["b"]);
});

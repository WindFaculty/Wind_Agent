import { expect, test } from "bun:test";
import type { Item, ItemBody } from "@/shared/api";
import { summarize, timeline } from "./entries";

let count = 0;
const item = (body: ItemBody, complete = true): Item => ({ item_id: `i${++count}`, complete, body });
const say = (text: string) => item({ type: "assistant_message", text, spoken: false });
const tool = (kind: "read" | "exec", title: string, status: "completed" | "running" | "waiting_approval" = "completed") =>
  item({ type: "tool_call", tool: "t", tool_call_id: "c", kind, title, status, args_preview: "" });

test("work between two messages folds into one group", () => {
  const entries = timeline([say("a"), tool("read", "x"), tool("read", "y"), tool("exec", "z"), say("b")]);
  expect(entries.map((entry) => entry.type)).toEqual(["agent", "work", "agent"]);
  expect(entries[1]).toMatchObject({ summary: "Đọc 2, chạy 1" });
});

test("a group in progress says what is happening now", () => {
  const [work] = timeline([tool("read", "x"), tool("exec", "bun test", "running")]);
  expect(work).toMatchObject({ summary: "Chạy bun test" });
});

test("finished reasoning does not leave an empty group", () => {
  expect(timeline([item({ type: "reasoning", text: "…" })])).toEqual([]);
  expect(timeline([item({ type: "reasoning", text: "…" }, false)])[0]).toMatchObject({ summary: "Suy nghĩ" });
});

test("a message shows once its first text arrives", () => {
  expect(timeline([item({ type: "assistant_message", text: "", spoken: false }, false)])).toEqual([]);
});

test("a type from a newer host does not break the conversation", () => {
  const unknown = item({ type: "hologram" } as unknown as ItemBody);
  expect(timeline([say("a"), unknown]).map((entry) => entry.type)).toEqual(["agent", "work"]);
});

test("what the host tells the agent is not shown as said by the user", () => {
  const said = (origin: "user" | "system") =>
    item({ type: "user_message", content: [{ type: "text", text: "x" }], origin, spoken: false });
  expect(timeline([said("user"), said("system")]).map((entry) => entry.type)).toEqual(["user", "work"]);
});

test("a group names what a worker reported last", () => {
  const news = (title: string) => item({ type: "activity", kind: "orchestration", title, ok: true });
  expect(timeline([news("A đang hỏi"), tool("exec", "z"), news("B đã xong"), tool("exec", "y")])[0]).toMatchObject({ summary: "B đã xong" });
});

test("a change lists each file", () => {
  const change = item({
    type: "change",
    change_id: "c",
    files: [
      { path: "a.ts", kind: "created", added_lines: 1, removed_lines: 0 },
      { path: "b.ts", kind: "modified", added_lines: 1, removed_lines: 0 },
    ],
  });
  const [work] = timeline([change]);
  expect(work?.type === "work" && summarize(work.steps)).toBe("Viết 1, sửa 1");
});

test("a tool title does not repeat the verb, and its change is not counted again", () => {
  const edit = item({ type: "tool_call", tool: "t", tool_call_id: "c", kind: "edit", title: "Sửa a.ts", status: "completed", args_preview: "" });
  const change = item({ type: "change", change_id: "c", files: [{ path: "a.ts", kind: "modified", added_lines: 1, removed_lines: 0 }] });
  const [work] = timeline([edit, change]);
  expect(work?.type === "work" && work.steps.map((step) => step.text)).toEqual(["a.ts"]);
});

test("saved checkpoints and the list of steps are not work to read about", () => {
  const todo = item({ type: "tool_call", tool: "todo_write", tool_call_id: "c", kind: "other", title: "todo_write", status: "completed", args_preview: "" });
  const checkpoint = item({ type: "checkpoint", checkpoint_id: "k", files_changed: 1 } as ItemBody);
  expect(timeline([say("a"), todo, checkpoint, say("b")]).map((entry) => entry.type)).toEqual(["agent", "agent"]);
});

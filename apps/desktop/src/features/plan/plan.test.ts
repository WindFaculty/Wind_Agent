import { expect, test } from "bun:test";
import type { FileChange, Item } from "@/shared/api";
import { results, steps } from "./plan";

const change = (...files: Pick<FileChange, "path" | "kind" | "old_path">[]): Item => ({
  item_id: crypto.randomUUID(),
  complete: true,
  body: { type: "change", change_id: "c", files: files.map((file) => ({ added_lines: 1, removed_lines: 0, ...file })) },
});

test("results show each file once, newest first", () => {
  const items = [change({ path: "a", kind: "modified" }), change({ path: "b", kind: "modified" }), change({ path: "a", kind: "modified" })];
  expect(results(items).map((file) => file.path)).toEqual(["a", "b"]);
});

test("a new file stays new after edits and renames, until it is deleted", () => {
  const born = change({ path: "a", kind: "created" });
  expect(results([born, change({ path: "a", kind: "modified" })])).toEqual([{ path: "a", kind: "created" }]);
  expect(results([born, change({ path: "b", old_path: "a", kind: "renamed" })])).toEqual([{ path: "b", kind: "created" }]);
  expect(results([born, change({ path: "a", kind: "deleted" })])).toEqual([{ path: "a", kind: "deleted" }]);
});

test("only a working agent has a current step", () => {
  const todos = [{ text: "1", done: true }, { text: "2", done: false }, { text: "3", done: false }];
  expect(steps(todos, true).map((step) => step.state)).toEqual(["done", "now", "later"]);
  expect(steps(todos, false).map((step) => step.state)).toEqual(["done", "later", "later"]);
});

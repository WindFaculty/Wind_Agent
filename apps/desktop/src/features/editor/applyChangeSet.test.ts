import { expect, test } from "bun:test";
import type { editor } from "monaco-editor/editor";
import { applyChangeSetToModel } from "./applyChangeSet";

test("one ChangeSet is one undo group", () => {
  const calls: string[] = [];
  const fake = {
    pushStackElement() {
      calls.push("stack");
    },
    pushEditOperations(
      _before: unknown,
      edits: readonly { text: string }[],
      cursor: (inverse: unknown[]) => null,
    ) {
      calls.push(`edits:${edits.length}:${cursor([])}`);
      return null;
    },
  };
  const edits = [
    { range: {}, text: "a" },
    { range: {}, text: "b" },
  ] as unknown as editor.IIdentifiedSingleEditOperation[];

  applyChangeSetToModel(fake as unknown as editor.ITextModel, edits);
  expect(calls).toEqual(["stack", "edits:2:null", "stack"]);
});

test("an empty ChangeSet leaves the undo stack untouched", () => {
  let stacks = 0;
  const fake = {
    pushStackElement() {
      stacks += 1;
    },
    pushEditOperations() {
      throw new Error("must not be called");
    },
  };
  applyChangeSetToModel(fake as unknown as editor.ITextModel, []);
  expect(stacks).toBe(0);
});

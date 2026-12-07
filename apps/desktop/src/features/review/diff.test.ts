import { expect, test } from "bun:test";
import type { ChangeSetFile } from "../../generated/protocol";
import { previewContent, visibleWindow } from "./diff";

function file(previews: string[]): ChangeSetFile {
  return {
    path: "src/main.ts",
    status: "modified",
    hunks: previews.map((preview, index) => ({
      hunk_id: `hunk-${index}`,
      old_start: 1,
      old_lines: 1,
      new_start: 1,
      new_lines: 1,
      preview,
      review_state: "unreviewed",
    })),
    review_state: "unreviewed",
    added: 0,
    removed: 0,
    binary: false,
  };
}

test("the virtual window only covers visible rows plus overscan", () => {
  expect(visibleWindow(10, 100, 0, 300)).toEqual({ start: 0, end: 4 });
  expect(visibleWindow(10, 100, 500, 300)).toEqual({ start: 4, end: 9 });
  expect(visibleWindow(3, 100, 0, 300)).toEqual({ start: 0, end: 3 });
  expect(visibleWindow(0, 100, 0, 300)).toEqual({ start: 0, end: 0 });
});

test("hunk previews are the fallback when CAS refs are absent", () => {
  expect(previewContent(file(["-a\n+b", "-c\n+d"]))).toBe("-a\n+b\n\n-c\n+d");
  expect(previewContent(file([]))).toBe("");
});

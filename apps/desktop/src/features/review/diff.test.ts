import { expect, test } from "bun:test";
import type { Hunk } from "../../generated/protocol";
import { reconstructOriginal, visibleWindow } from "./diff";

function hunk(
  oldStart: number,
  oldLines: number,
  newStart: number,
  newLines: number,
  preview: string,
): Hunk {
  return {
    hunk_id: `${oldStart}-${newStart}`,
    old_start: oldStart,
    old_lines: oldLines,
    new_start: newStart,
    new_lines: newLines,
    preview,
  };
}

test("the virtual window only covers visible rows plus overscan", () => {
  expect(visibleWindow(10, 100, 0, 300)).toEqual({ start: 0, end: 4 });
  expect(visibleWindow(10, 100, 500, 300)).toEqual({ start: 4, end: 9 });
  expect(visibleWindow(3, 100, 0, 300)).toEqual({ start: 0, end: 3 });
  expect(visibleWindow(0, 100, 0, 300)).toEqual({ start: 0, end: 0 });
});

test("reconstructing the pre-image applies hunks bottom-up", () => {
  const post = "a\nB\nc\nD\ne";
  const original = reconstructOriginal(post, [
    hunk(2, 1, 2, 1, "-b\n+B"),
    hunk(4, 1, 4, 1, "-d\n+D"),
  ]);
  expect(original).toBe("a\nb\nc\nd\ne");
});

test("an insertion hunk and a deletion hunk invert correctly", () => {
  const inserted = reconstructOriginal("a\nnew\nb", [
    hunk(2, 0, 2, 1, "+new"),
  ]);
  expect(inserted).toBe("a\nb");

  const deleted = reconstructOriginal("a\nb", [hunk(1, 1, 1, 0, "-removed")]);
  expect(deleted).toBe("removed\na\nb");
});

test("an unparseable preview leaves the original unknown", () => {
  expect(reconstructOriginal("a\nb", [hunk(1, 1, 1, 1, "@@ -1 +1 @@")])).toBeNull();
});

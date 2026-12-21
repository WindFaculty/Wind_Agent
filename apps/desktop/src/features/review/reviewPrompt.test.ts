import { describe, expect, test } from "bun:test";
import type { ReviewNote } from "../../generated/protocol";
import { buildReviewPrompt } from "./reviewPrompt";

function note(overrides: Partial<ReviewNote> & { id: string; path: string; start_line: number }): ReviewNote {
  const start = overrides.start_line;
  const end = overrides.end_line === undefined ? start : Number(overrides.end_line);
  return {
    id: overrides.id,
    changeset_id: overrides.changeset_id ?? "cs-1",
    path: overrides.path,
    start_line: start,
    end_line: end,
    side: overrides.side ?? "new",
    body: overrides.body ?? `Ghi chú ${overrides.id}`,
    resolved: overrides.resolved ?? false,
    created_ms: overrides.created_ms ?? 1,
    updated_ms: overrides.updated_ms ?? 1,
    anchor: overrides.anchor ?? {
      line_text: `line ${start}`,
      context_before: [`before ${start}`],
      context_after: [`after ${end}`],
      outdated: false,
    },
  };
}

describe("buildReviewPrompt (U18)", () => {
  test("merges three notes across two files into one prompt in (path, start_line) order with anchors", () => {
    const notes = [
      note({ id: "n3", path: "src/b.ts", start_line: 3, body: "Đổi tên hàm" }),
      note({ id: "n1", path: "src/a.ts", start_line: 5, end_line: 6, body: "Tách nhánh lỗi" }),
      note({ id: "n2", path: "src/a.ts", start_line: 2, body: "Sửa chú thích" }),
      note({ id: "n4", path: "src/a.ts", start_line: 9, body: "Đã xử lý xong", resolved: true }),
    ];
    const prompt = buildReviewPrompt(notes);
    expect(prompt).not.toBeNull();
    const text = prompt ?? "";
    const order = ["src/a.ts:2-2", "src/a.ts:5-6", "src/b.ts:3-3"];
    const positions = order.map((location) => text.indexOf(location));
    expect(positions.every((position) => position >= 0)).toBe(true);
    expect([...positions].sort((a, b) => a - b)).toEqual(positions);
    expect(text).toContain("## src/a.ts");
    expect(text).toContain("## src/b.ts");
    expect(text).toContain("before 2\n   line 2\n   after 2");
    expect(text).toContain("Ghi chú: Sửa chú thích");
    expect(text).toContain("Ghi chú: Tách nhánh lỗi");
    expect(text).toContain("Ghi chú: Đổi tên hàm");
    expect(text).not.toContain("Đã xử lý xong");
    expect(text).not.toContain("src/a.ts:9-9");
  });

  test("returns null when there are no unresolved notes and marks outdated anchors", () => {
    expect(buildReviewPrompt([])).toBeNull();
    expect(buildReviewPrompt([note({ id: "n1", path: "a.ts", start_line: 1, resolved: true })])).toBeNull();
    const prompt = buildReviewPrompt([
      note({
        id: "n2",
        path: "a.ts",
        start_line: 4,
        anchor: {
          line_text: "const gone = 1;",
          context_before: [],
          context_after: [],
          outdated: true,
        },
      }),
    ]);
    expect(prompt).toContain("a.ts:4-4 (new) [outdated: dòng neo không còn khớp]");
    expect(prompt).toContain("const gone = 1;");
  });
});

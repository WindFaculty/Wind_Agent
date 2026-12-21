import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { ReviewNote } from "../../generated/protocol";
import { ReviewNotes } from "./ReviewNotes";

function makeNote(resolved: boolean): ReviewNote {
  return {
    id: "note_1",
    changeset_id: "cs-1",
    path: "src/app.ts",
    start_line: 2,
    end_line: 2,
    side: "new",
    body: "Sửa tên biến",
    resolved,
    created_ms: 1,
    updated_ms: 1,
    anchor: {
      line_text: "const value = 1;",
      context_before: ["const before = 0;"],
      context_after: ["const after = 2;"],
      outdated: false,
    },
  };
}

const noop = () => {};

function render(notes: ReviewNote[]) {
  return renderToStaticMarkup(
    <ReviewNotes
      notes={notes}
      gutterLines={[2, 3]}
      sessions={[
        { id: "s1", title: "Phiên hiện tại" },
        { id: "s2", title: "Phiên khác" },
      ]}
      currentSessionId="s1"
      onAdd={noop}
      onUpdate={noop}
      onResolve={noop}
      onDelete={noop}
      onSend={noop}
    />,
  );
}

test("gutter has labelled add buttons and send button exists only with unresolved notes", () => {
  const withUnresolved = render([makeNote(false)]);
  expect(withUnresolved).toMatch(/aria-label="Thêm ghi chú tại dòng 2"/);
  expect(withUnresolved).toMatch(/aria-label="Thêm ghi chú tại dòng 3"/);
  expect(withUnresolved).toContain('data-testid="note-gutter-add"');
  expect(withUnresolved).toContain('data-testid="review-send"');
  expect(withUnresolved).toContain("Gửi cho agent");
  expect(withUnresolved).toMatch(/aria-label="Đánh dấu đã giải quyết ghi chú tại src\/app\.ts:2-2"/);
  expect(withUnresolved).toMatch(/aria-label="Xóa ghi chú tại src\/app\.ts:2-2"/);
  expect(withUnresolved).toMatch(/aria-label="Sửa ghi chú tại src\/app\.ts:2-2"/);

  const onlyResolved = render([makeNote(true)]);
  expect(onlyResolved).not.toContain('data-testid="review-send"');
  expect(onlyResolved).toMatch(/aria-label="Mở lại ghi chú tại src\/app\.ts:2-2"/);
});

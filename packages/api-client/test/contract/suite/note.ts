/** Shared contract scenarios for `change.note.*`. */
import { expect } from "bun:test";

import type { WorkspaceEvent } from "../../../src";
import { failure, type Scenario, watch } from "../suite";

const NOTES_FILE = "contract-notes.txt";

export const noteScenarios: Scenario[] = [
  {
    name: "note: thêm, sửa, giải quyết, xóa với sự kiện và revision",
    needs: [
      "file.write",
      "file.list",
      "change.note.add",
      "change.note.update",
      "change.note.resolve",
      "change.note.delete",
      "change.note.list",
    ],
    async run({ api, host }) {
      const workspace_id = host.workspaceId;
      const written = await api.file.write({
        workspace_id,
        path: NOTES_FILE,
        expected_version: { sha256: "", size: 0, mtime_ms: 0 },
        content: "one\ntwo\nthree\n",
      });
      const tree = await api.file.list({ workspace_id, path: "", depth: 3 });
      const topic = `workspace:${workspace_id}` as const;
      const events = await watch<WorkspaceEvent>(
        api,
        topic,
        tree.watermark,
        async () => (await api.file.list({ workspace_id, path: "", depth: 1 })).watermark,
      );

      const lineNote = await api.change.note.add({
        workspace_id,
        path: NOTES_FILE,
        anchor: { kind: "line", range: { start_line: 2, end_line: 2 } },
        body: "Ghi chú dòng hai",
      });
      expect(lineNote.revision).toBe(1);
      expect(lineNote.resolved).toBe(false);
      expect(lineNote.outdated).toBe(false);
      expect(lineNote.anchor).toEqual({ kind: "line", range: { start_line: 2, end_line: 2 } });
      await events.wait(
        (event) => event.type === "note.added" && event.data.note_id === lineNote.note_id,
        "note.added dòng",
      );

      const quoteNote = await api.change.note.add({
        workspace_id,
        path: NOTES_FILE,
        anchor: { kind: "quote", quote: { exact: "two" } },
        body: "Trích đoạn",
      });
      expect(quoteNote.anchor).toEqual({ kind: "quote", quote: { exact: "two" } });
      await events.wait(
        (event) => event.type === "note.added" && event.data.note_id === quoteNote.note_id,
        "note.added trích đoạn",
      );

      const pageNote = await api.change.note.add({
        workspace_id,
        path: NOTES_FILE,
        anchor: { kind: "quote", quote: { exact: "three", selector: "p" } },
        body: "Trên trang",
      });
      expect(pageNote.anchor).toEqual({
        kind: "quote",
        quote: { exact: "three", selector: "p" },
      });

      const onChange = await api.change.note.add({
        workspace_id,
        change_id: written.change_id,
        path: NOTES_FILE,
        anchor: { kind: "quote", quote: { exact: "one" } },
        body: "Theo thay đổi",
      });
      expect(onChange.change_id).toBe(written.change_id);
      await events.wait(
        (event) => event.type === "note.added" && event.data.note_id === onChange.note_id,
        "note.added theo thay đổi",
      );

      const list = await api.change.note.list({ workspace_id, path: NOTES_FILE });
      expect(list.items.map((note) => note.note_id)).toEqual([
        lineNote.note_id,
        quoteNote.note_id,
        pageNote.note_id,
        onChange.note_id,
      ]);
      expect(list.watermark.epoch.length).toBeGreaterThan(0);
      const byChange = await api.change.note.list({
        workspace_id,
        change_id: written.change_id,
      });
      expect(byChange.items.map((note) => note.note_id)).toEqual([onChange.note_id]);
      const unknownWorkspace = await api.change.note.list({ workspace_id: "ws_khong_co" });
      expect(unknownWorkspace.items).toEqual([]);

      const emptyBody = await failure(
        () =>
          api.change.note.add({
            workspace_id,
            path: NOTES_FILE,
            anchor: { kind: "line", range: { start_line: 1, end_line: 1 } },
            body: "   ",
          }),
        "invalid_params",
      );
      expect(emptyBody.details?.field).toBe("body");
      const emptyQuote = await failure(
        () =>
          api.change.note.add({
            workspace_id,
            path: NOTES_FILE,
            anchor: { kind: "quote", quote: { exact: "  " } },
            body: "x",
          }),
        "invalid_params",
      );
      expect(emptyQuote.details?.field).toBe("anchor.quote.exact");
      const badRange = await failure(
        () =>
          api.change.note.add({
            workspace_id,
            path: NOTES_FILE,
            anchor: { kind: "line", range: { start_line: 0, end_line: 1 } },
            body: "x",
          }),
        "invalid_params",
      );
      expect(badRange.details?.field).toBe("anchor.range");
      const missingFile = await failure(
        () =>
          api.change.note.add({
            workspace_id,
            path: "khong/co.txt",
            anchor: { kind: "line", range: { start_line: 1, end_line: 1 } },
            body: "x",
          }),
        "not_found",
      );
      expect(missingFile.details?.path).toBe("khong/co.txt");

      const updated = await api.change.note.update({
        note_id: lineNote.note_id,
        expected_revision: 1,
        body: "Đã sửa chữ",
      });
      expect(updated.revision).toBe(2);
      expect(updated.body).toBe("Đã sửa chữ");
      await events.wait(
        (event) =>
          event.type === "note.updated" &&
          event.data.note_id === lineNote.note_id &&
          event.data.revision === 2,
        "note.updated sửa chữ",
      );
      const stale = await failure(
        () =>
          api.change.note.update({
            note_id: lineNote.note_id,
            expected_revision: 1,
            body: "cũ",
          }),
        "conflict",
      );
      expect(stale.details?.current_revision).toBe(2);

      const moved = await api.change.note.update({
        note_id: lineNote.note_id,
        expected_revision: 2,
        anchor: { kind: "quote", quote: { exact: "two" } },
      });
      expect(moved.revision).toBe(3);
      expect(moved.anchor).toEqual({ kind: "quote", quote: { exact: "two" } });
      expect(moved.outdated).toBe(false);
      await events.wait(
        (event) =>
          event.type === "note.updated" &&
          event.data.note_id === lineNote.note_id &&
          event.data.revision === 3,
        "note.updated đổi neo",
      );
      const nothing = await api.change.note.update({
        note_id: lineNote.note_id,
        expected_revision: 3,
      });
      expect(nothing.revision).toBe(3);

      const resolved = await api.change.note.resolve({
        note_id: lineNote.note_id,
        expected_revision: 3,
        resolved: true,
      });
      expect(resolved.resolved).toBe(true);
      expect(resolved.revision).toBe(4);
      await events.wait(
        (event) =>
          event.type === "note.updated" &&
          event.data.note_id === lineNote.note_id &&
          event.data.revision === 4 &&
          event.data.resolved,
        "note.updated giải quyết",
      );
      const same = await api.change.note.resolve({
        note_id: lineNote.note_id,
        expected_revision: 4,
        resolved: true,
      });
      expect(same.revision).toBe(4);

      const deleted = await api.change.note.delete({
        note_id: lineNote.note_id,
        expected_revision: 4,
      });
      expect(deleted).toEqual({});
      await events.wait(
        (event) =>
          event.type === "note.deleted" && event.data.note_id === lineNote.note_id,
        "note.deleted",
      );
      const left = await api.change.note.list({ workspace_id, path: NOTES_FILE });
      expect(left.items.map((note) => note.note_id)).not.toContain(lineNote.note_id);
      expect(left.items).toHaveLength(3);
      await failure(() => api.change.note.delete({ note_id: "note_khong_co" }), "not_found");
      await failure(
        () => api.change.note.resolve({ note_id: "note_khong_co", resolved: true }),
        "not_found",
      );
    },
  },
];

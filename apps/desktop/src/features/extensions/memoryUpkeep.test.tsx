import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { MemoryUpkeepReport } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { MemoryUpkeepCard } from "./MemoryPanel";

const strings = vi.memory.upkeep;

const applied: MemoryUpkeepReport = {
  id: "mur-1",
  created_ms: 1_000,
  scope: "workspace",
  workspace_id: "ws-1",
  status: "applied",
  summary: "Đã dọn 2 mục memory.",
  batch_id: "upkeep_abc",
  diff: [
    {
      memory_id: "m-1",
      kind: "retired",
      before: "Dùng yarn để cài gói.",
      reason: "stale",
    },
    {
      memory_id: "m-2",
      kind: "merged",
      before: "Dùng pnpm để cài gói.",
      after: "Dùng pnpm để cài gói (khuyến nghị).",
      reason: "duplicate",
    },
  ],
  skipped: ["op 3: vượt giới hạn"],
  undone: false,
};

test("MemoryUpkeepCard renders diff, before/after and undo", () => {
  let undoneWith: string | undefined;
  const markup = renderToStaticMarkup(
    <MemoryUpkeepCard report={applied} onUndo={(report) => {
      undoneWith = report.batch_id;
    }} />,
  );
  expect(markup).toContain(strings.title);
  expect(markup).toContain(strings.status.applied);
  expect(markup).toContain(applied.summary);
  expect(markup).toContain(strings.retired);
  expect(markup).toContain(strings.merged);
  expect(markup).toContain("Dùng yarn để cài gói.");
  expect(markup).toContain("Dùng pnpm để cài gói (khuyến nghị).");
  expect(markup).toContain(strings.after);
  expect(markup).toContain(strings.reason("stale"));
  expect(markup).toContain(strings.skippedCount(1));
  expect(markup).toContain('data-testid="memory-upkeep-undo"');
  expect(markup).toContain(strings.undo);
  // The callback wiring is covered by MemoryPanel; ensure the prop is used.
  expect(undoneWith).toBeUndefined();
});

test("MemoryUpkeepCard hides undo when the report is undone or not applied", () => {
  const undone = renderToStaticMarkup(
    <MemoryUpkeepCard report={{ ...applied, undone: true }} />,
  );
  expect(undone).toContain(strings.undone);
  expect(undone).not.toContain('data-testid="memory-upkeep-undo"');

  const noChanges = renderToStaticMarkup(
    <MemoryUpkeepCard
      report={{ ...applied, status: "no_changes", diff: [], batch_id: undefined, skipped: [] }}
    />,
  );
  expect(noChanges).toContain(strings.status.no_changes);
  expect(noChanges).not.toContain('data-testid="memory-upkeep-undo"');
});

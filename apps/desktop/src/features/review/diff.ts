import type { ChangeSetFile } from "../../generated/protocol";

export interface VisibleWindow {
  start: number;
  end: number;
}

/** Row offsets for the simple virtualised file list (no dependency). */
export function visibleWindow(
  total: number,
  rowHeight: number,
  scrollTop: number,
  viewportHeight: number,
  overscan = 1,
): VisibleWindow {
  if (total <= 0 || rowHeight <= 0) return { start: 0, end: 0 };
  const first = Math.floor(Math.max(0, scrollTop) / rowHeight);
  const visible = Math.max(1, Math.ceil(Math.max(0, viewportHeight) / rowHeight));
  const start = Math.max(0, first - overscan);
  const end = Math.min(total, first + visible + overscan);
  return { start, end };
}

/** Text shown when CAS refs are absent (binary files or malformed changesets). */
export function previewContent(file: ChangeSetFile): string {
  const lines = file.hunks.map((hunk) => hunk.preview);
  return lines.length === 0 ? "" : lines.join("\n\n");
}

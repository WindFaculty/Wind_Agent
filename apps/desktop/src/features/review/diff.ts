import type { ChangeSetFile, Hunk } from "../../generated/protocol";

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

interface PreviewLine {
  kind: " " | "+" | "-";
  text: string;
}

function parsePreview(preview: string): PreviewLine[] | null {
  if (preview.length === 0) return null;
  const lines = preview.split(/\r?\n/);
  if (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
  if (lines.length === 0) return null;
  const parsed: PreviewLine[] = [];
  for (const line of lines) {
    const marker = line.slice(0, 1);
    if (marker !== " " && marker !== "+" && marker !== "-") return null;
    parsed.push({ kind: marker, text: line.slice(1) });
  }
  return parsed;
}

/**
 * Reconstruct the pre-image shown in a ChangeSet by applying the inverse of
 * each hunk to the current file. The protocol only carries hunk previews (no
 * pre/post image), so this works when the preview is a plain unified-diff
 * snippet; otherwise returns null and the UI shows the previews instead.
 */
export function reconstructOriginal(postContent: string, hunks: Hunk[]): string | null {
  const lines = postContent.split("\n");
  const ordered = [...hunks].sort((left, right) => Number(right.new_start) - Number(left.new_start));
  for (const hunk of ordered) {
    const parsed = parsePreview(hunk.preview);
    if (!parsed) return null;
    const inserted = parsed.filter((line) => line.kind !== "-").map((line) => line.text);
    const removed = parsed.filter((line) => line.kind !== "+").map((line) => line.text);
    const start = Number(hunk.new_start) - 1;
    const count = Number(hunk.new_lines);
    if (start < 0 || start > lines.length) return null;
    if (inserted.length !== count || removed.length !== Number(hunk.old_lines)) return null;
    const current = lines.slice(start, start + count);
    if (current.length !== inserted.length) return null;
    for (let index = 0; index < inserted.length; index += 1) {
      if (current[index] !== inserted[index]) return null;
    }
    lines.splice(start, count, ...removed);
  }
  return lines.join("\n");
}

/** Fallback original text when the protocol preview cannot be inverted. */
export function previewOriginal(file: ChangeSetFile): string {
  return file.hunks.map((hunk) => hunk.preview).join("\n\n");
}

export function conflictForPath(
  conflicts: readonly { path: string }[],
  path: string,
): { path: string } | undefined {
  return conflicts.find((conflict) => conflict.path === path);
}

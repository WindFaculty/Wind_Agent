import type { ReviewNote } from "../../generated/protocol";

/** Notes that still need an agent's attention, in stable prompt order. */
export function unresolvedNotes(notes: ReviewNote[]): ReviewNote[] {
  return notes.filter((note) => !note.resolved).slice().sort(compareNotes);
}

function compareNotes(a: ReviewNote, b: ReviewNote): number {
  if (a.path !== b.path) return a.path < b.path ? -1 : 1;
  const startDiff = Number(a.start_line) - Number(b.start_line);
  if (startDiff !== 0) return startDiff;
  const endDiff = Number(a.end_line) - Number(b.end_line);
  if (endDiff !== 0) return endDiff;
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/** `path:start-end` location shown in the UI and in the prompt. */
export function noteLocation(note: ReviewNote): string {
  return `${note.path}:${Number(note.start_line)}-${Number(note.end_line)}`;
}

/** Anchored code lines (context before + anchored line + context after). */
export function anchoredSnippet(note: ReviewNote): string[] {
  return [
    ...note.anchor.context_before,
    note.anchor.line_text,
    ...note.anchor.context_after,
  ];
}

/**
 * Combines every unresolved note into one prompt grouped by file and ordered
 * by `(path, start_line, end_line, id)`. Returns `null` when there is nothing
 * unresolved to send.
 */
export function buildReviewPrompt(notes: ReviewNote[]): string | null {
  const open = unresolvedNotes(notes);
  if (open.length === 0) return null;
  const lines: string[] = [
    "Hãy xử lý các ghi chú review sau cho ChangeSet này (chỉ gồm ghi chú chưa giải quyết).",
    "Sửa đúng theo từng ghi chú và giữ nguyên các phần còn lại.",
    "",
  ];
  let currentPath: string | null = null;
  let index = 0;
  for (const note of open) {
    if (note.path !== currentPath) {
      currentPath = note.path;
      lines.push(`## ${note.path}`);
    }
    index += 1;
    const outdated = note.anchor.outdated ? " [outdated: dòng neo không còn khớp]" : "";
    lines.push(`${index}. ${noteLocation(note)} (${note.side})${outdated}`);
    lines.push("   Mã được neo:");
    lines.push("   ```");
    for (const line of anchoredSnippet(note)) lines.push(`   ${line}`);
    lines.push("   ```");
    lines.push(`   Ghi chú: ${note.body}`);
    lines.push("");
  }
  return lines.join("\n").trimEnd();
}

export interface DiffRow {
  /** `gap` stands for the unchanged lines that are left out. */
  kind: "same" | "added" | "removed" | "gap";
  text: string;
  /** Line number, in the new file unless the line was removed. */
  line?: number;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/** Rows of a unified diff of one file. */
export function parseDiff(diff: string): DiffRow[] {
  const rows: DiffRow[] = [];
  let [before, after] = [0, 0];
  // Header lines come before the first hunk, where a removed line could look the same.
  let inside = false;
  for (const line of diff.replace(/\n$/, "").split(/\r?\n/)) {
    const hunk = HUNK.exec(line);
    if (hunk) {
      [before, after] = [Number(hunk[1]), Number(hunk[2])];
      if (inside || after > 1) rows.push({ kind: "gap", text: "" });
      inside = true;
    } else if (!inside || line.startsWith("\\")) {
      continue;
    } else if (line.startsWith("+")) {
      rows.push({ kind: "added", text: line.slice(1), line: after++ });
    } else if (line.startsWith("-")) {
      rows.push({ kind: "removed", text: line.slice(1), line: before++ });
    } else {
      rows.push({ kind: "same", text: line.slice(1), line: after++ });
      before++;
    }
  }
  return rows;
}

import type { FsTreeEntry } from "../../generated/protocol";

export interface TreeRow {
  path: string;
  name: string;
  kind: FsTreeEntry["kind"];
  isSecret: boolean;
  ignored: boolean;
  depth: number;
}

export function flattenTree(
  tree: Record<string, FsTreeEntry[]>,
  expanded: Record<string, boolean>,
  path = "",
  depth = 0,
  rows: TreeRow[] = [],
): TreeRow[] {
  for (const entry of tree[path] ?? []) {
    rows.push({
      path: entry.path,
      name: entry.path.split("/").pop() ?? entry.path,
      kind: entry.kind,
      isSecret: entry.is_secret,
      ignored: entry.is_ignored,
      depth,
    });
    if (entry.kind === "directory" && expanded[entry.path]) {
      flattenTree(tree, expanded, entry.path, depth + 1, rows);
    }
  }
  return rows;
}

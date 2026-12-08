import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { vi } from "../../i18n/vi";
import { activeHost, ensureTree } from "../../state/runtime";
import { useEditorStore } from "../../state/editorStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { openFile } from "../editor/editorActions";
import { flattenTree, type TreeRow } from "./tree";

export function FileTree({ workspaceId }: { workspaceId: string }) {
  const workspace = useWorkspaceStore((state) => state.workspaces[workspaceId]);
  const [focusedPath, setFocusedPath] = useState<string | null>(null);
  const rowRefs = useRef(new Map<string, HTMLButtonElement>());

  const rows = useMemo(
    () => flattenTree(workspace?.tree ?? {}, workspace?.expanded ?? {}),
    [workspace?.tree, workspace?.expanded],
  );

  useEffect(() => {
    if (!workspace || workspace.tree[""] !== undefined || workspace.treeLoading[""]) return;
    void ensureTree(workspaceId, "");
  }, [workspaceId, workspace?.tree[""], workspace?.treeLoading[""]]);

  useEffect(() => {
    if (focusedPath) rowRefs.current.get(focusedPath)?.focus();
  }, [focusedPath]);

  async function open(row: TreeRow) {
    if (row.kind === "directory") {
      const store = useWorkspaceStore.getState();
      const expanded = !workspace?.expanded[row.path];
      store.setExpanded(workspaceId, row.path, expanded);
      if (expanded && workspace?.tree[row.path] === undefined) {
        try {
          await ensureTree(workspaceId, row.path);
        } catch {
          // ensureTree records the error in the store.
        }
      }
      return;
    }
    try {
      await openFile(useEditorStore, activeHost(), workspaceId, row.path);
    } catch {
      useWorkspaceStore
        .getState()
        .setTreeError(workspaceId, row.path, vi.workspace.treeError);
    }
  }

  function moveFocus(index: number, delta: number) {
    const next = rows[index + delta];
    if (next) setFocusedPath(next.path);
  }

  function parentOf(row: TreeRow): TreeRow | undefined {
    for (let index = rows.indexOf(row) - 1; index >= 0; index -= 1) {
      const candidate = rows[index];
      if (candidate && candidate.depth < row.depth) return candidate;
    }
    return undefined;
  }

  function onKeyDown(event: KeyboardEvent<HTMLButtonElement>, row: TreeRow) {
    const index = rows.indexOf(row);
    switch (event.key) {
      case "ArrowDown":
        moveFocus(index, 1);
        break;
      case "ArrowUp":
        moveFocus(index, -1);
        break;
      case "ArrowRight":
        if (row.kind === "directory") {
          if (!workspace?.expanded[row.path]) {
            void open(row);
          } else {
            const next = rows[index + 1];
            if (next && next.depth > row.depth) setFocusedPath(next.path);
          }
        }
        break;
      case "ArrowLeft":
        if (row.kind === "directory" && workspace?.expanded[row.path]) {
          useWorkspaceStore.getState().setExpanded(workspaceId, row.path, false);
        } else {
          const parent = parentOf(row);
          if (parent) setFocusedPath(parent.path);
        }
        break;
      case "Enter":
      case " ":
        void open(row);
        break;
      default:
        return;
    }
    event.preventDefault();
  }

  if (!workspace) return null;

  return (
    <div className="file-tree" data-testid="file-tree">
      <h3 className="sidebar-heading">{vi.workspace.files}</h3>
      {workspace.treeError[""] ? (
        <p className="error-text">{vi.workspace.treeError}</p>
      ) : workspace.tree[""] === undefined ? (
        <p className="muted">{vi.workspace.treeLoading}</p>
      ) : rows.length === 0 ? (
        <p className="muted">{vi.workspace.emptyTree}</p>
      ) : (
        <div role="tree" aria-label={vi.workspace.files} className="tree">
          {rows.map((row) => {
            const expanded = row.kind === "directory" && workspace.expanded[row.path];
            return (
              <button
                key={row.path}
                type="button"
                role="treeitem"
                data-testid="tree-row"
                data-path={row.path}
                aria-expanded={row.kind === "directory" ? Boolean(expanded) : undefined}
                aria-level={row.depth + 1}
                tabIndex={row.path === (focusedPath ?? rows[0]?.path) ? 0 : -1}
                ref={(node) => {
                  if (node) rowRefs.current.set(row.path, node);
                  else rowRefs.current.delete(row.path);
                }}
                className={`tree-row${row.ignored ? " is-ignored" : ""}${
                  row.isSecret ? " is-secret" : ""
                }`}
                style={{ paddingLeft: `${0.4 + row.depth * 0.9}rem` }}
                onClick={() => {
                  setFocusedPath(row.path);
                  void open(row);
                }}
                onKeyDown={(event) => onKeyDown(event, row)}
                title={row.path}
              >
                <span className="tree-caret" aria-hidden="true">
                  {row.kind === "directory" ? (expanded ? "▾" : "▸") : "·"}
                </span>
                <span className="tree-name">{row.name}</span>
                {row.isSecret ? <span className="badge badge-secret">{vi.workspace.secret}</span> : null}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

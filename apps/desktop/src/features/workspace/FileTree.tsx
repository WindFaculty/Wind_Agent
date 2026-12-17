import { ChevronDown, ChevronRight, File, FileCode, FileJson, FileText, Folder, FolderOpen, GitBranch, Search, Settings } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { vi } from "../../i18n/vi";
import { activeHost, ensureTree } from "../../state/runtime";
import { editorTabId, useEditorStore } from "../../state/editorStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { openFile } from "../editor/editorActions";
import { flattenTree, type TreeRow } from "./tree";

function fileIcon(row: TreeRow, expanded: boolean) {
  if (row.kind === "directory") {
    const Icon = expanded ? FolderOpen : Folder;
    return <Icon size={15} fill="currentColor" />;
  }
  const name = row.name.toLowerCase();
  const extension = name.includes(".") ? name.split(".").pop() : "";
  if (name.startsWith(".git")) return <GitBranch size={14} className="icon-git" />;
  if (["toml", "lock", "ini", "yaml", "yml"].includes(extension ?? "")) {
    return <Settings size={14} />;
  }
  if (extension === "json" || extension === "jsonc") {
    return <FileJson size={14} className="icon-json" />;
  }
  if (
    ["ts", "tsx", "js", "jsx", "rs", "py", "sh", "css", "html"].includes(extension ?? "")
  ) {
    return <FileCode size={14} className="icon-code" />;
  }
  if (["md", "txt"].includes(extension ?? "")) {
    return <FileText size={14} className="icon-text" />;
  }
  return <File size={14} aria-hidden="true" />;
}

export function FileTree({ workspaceId }: { workspaceId: string }) {
  const workspace = useWorkspaceStore((state) => state.workspaces[workspaceId]);
  const tabs = useEditorStore((state) => state.tabs);
  const [focusedPath, setFocusedPath] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const rowRefs = useRef(new Map<string, HTMLButtonElement>());

  const rows = useMemo(() => {
    const loaded = workspace?.tree ?? {};
    const expanded = filter.trim().length > 0
      ? Object.fromEntries(Object.keys(loaded).map((path) => [path, true]))
      : (workspace?.expanded ?? {});
    const all = flattenTree(loaded, expanded);
    const query = filter.trim().toLowerCase();
    if (query.length === 0) return all;
    const keep = new Set<string>();
    for (const row of all) {
      if (!row.name.toLowerCase().includes(query) && !row.path.toLowerCase().includes(query)) {
        continue;
      }
      keep.add(row.path);
      const segments = row.path.split("/");
      for (let index = 1; index < segments.length; index += 1) {
        keep.add(segments.slice(0, index).join("/"));
      }
    }
    return all.filter((row) => keep.has(row.path));
  }, [filter, workspace?.tree, workspace?.expanded]);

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
      useUiStore.getState().openFileTab(workspaceId, row.path);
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
      <label className="tree-filter">
        <span className="visually-hidden">{vi.workspace.filter}</span>
        <Search size={15} aria-hidden="true" />
        <input
          type="search"
          aria-keyshortcuts="Control+p"
          value={filter}
          placeholder={vi.workspace.filterPlaceholder}
          onChange={(event) => setFilter(event.target.value)}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return;
            if (event.key === "ArrowDown" && rows[0]) {
              event.preventDefault();
              setFocusedPath(rows[0].path);
              rowRefs.current.get(rows[0].path)?.focus();
            }
            if (event.key === "Enter" && filter.trim()) {
              const firstFile = rows.find((row) => row.kind === "file");
              if (firstFile) void open(firstFile);
            }
          }}
        />
        <kbd aria-hidden="true">{"Ctrl+P"}</kbd>
      </label>
      {workspace.treeError[""] ? (
        <p className="error-text">{vi.workspace.treeError}</p>
      ) : workspace.tree[""] === undefined ? (
        <p className="muted">{vi.workspace.treeLoading}</p>
      ) : rows.length === 0 ? (
        <p className="muted">{vi.workspace.emptyTree}</p>
      ) : (
        <div role="tree" aria-label={vi.workspace.files} className="tree">
          {rows.map((row) => {
            const expanded = row.kind === "directory" && Boolean(workspace.expanded[row.path] || filter.trim());
            const dirty = tabs[editorTabId(workspaceId, row.path)]?.dirty;
            return (
              <button
                key={row.path}
                type="button"
                role="treeitem"
                data-testid="tree-row"
                data-path={row.path}
                aria-expanded={row.kind === "directory" ? expanded : undefined}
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
                  {row.kind === "directory" ? (
                    expanded ? (
                      <ChevronDown size={13} />
                    ) : (
                      <ChevronRight size={13} />
                    )
                  ) : null}
                </span>
                <span className="tree-icon" aria-hidden="true">
                  {fileIcon(row, expanded)}
                </span>
                <span className="tree-name">{row.name}</span>
                {dirty ? <span className="dirty-dot" role="img" aria-label={vi.editor.unsaved} title={vi.editor.unsaved} /> : null}
                {row.isSecret ? <span className="badge badge-secret">{vi.workspace.secret}</span> : null}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

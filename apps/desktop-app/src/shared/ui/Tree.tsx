import { useState, type ReactNode } from "react";
import { cx } from "../lib/cx";
import type { ToneName } from "../types/common";
import { Icon } from "./icons";
import { StatusDot } from "./primitives";

export interface TreeNode {
  id: string;
  label: ReactNode;
  meta?: ReactNode;
  tone?: ToneName;
  children?: TreeNode[];
}

interface TreeProps {
  nodes: TreeNode[];
  onSelect?: (node: TreeNode) => void;
  selectedId?: string | null;
  defaultOpenDepth?: number;
  className?: string;
}

/**
 * The agent hierarchy renderer. Generic on purpose: the agent feature supplies
 * the labels, this owns expand/collapse and selection.
 */
export function Tree({ nodes, onSelect, selectedId, defaultOpenDepth = 2, className }: TreeProps) {
  return (
    <ul className={cx("flex flex-col", className)} role="tree">
      {nodes.map((node) => (
        <TreeRow key={node.id} node={node} depth={0} onSelect={onSelect} selectedId={selectedId} defaultOpenDepth={defaultOpenDepth} />
      ))}
    </ul>
  );
}

function TreeRow({
  node,
  depth,
  onSelect,
  selectedId,
  defaultOpenDepth,
}: {
  node: TreeNode;
  depth: number;
  onSelect?: (node: TreeNode) => void;
  selectedId?: string | null;
  defaultOpenDepth: number;
}) {
  const [open, setOpen] = useState(depth < defaultOpenDepth);
  const hasChildren = (node.children?.length ?? 0) > 0;
  const selected = selectedId === node.id;

  return (
    <li role="treeitem" aria-expanded={hasChildren ? open : undefined}>
      <div
        className={cx(
          "group flex items-center gap-1.5 rounded-md py-1 pr-1.5 transition-colors",
          selected ? "bg-accent-soft" : "hover:bg-surface-2",
        )}
        style={{ paddingLeft: `${depth * 14 + 4}px` }}
      >
        {hasChildren ? (
          <button
            type="button"
            onClick={() => setOpen((value) => !value)}
            className="flex h-4 w-4 shrink-0 items-center justify-center text-subtle hover:text-text"
            aria-label={open ? "collapse" : "expand"}
          >
            <Icon name={open ? "chevron-down" : "chevron-right"} size={12} />
          </button>
        ) : (
          <span className="h-4 w-4 shrink-0" />
        )}
        <button
          type="button"
          onClick={onSelect ? () => onSelect(node) : undefined}
          className={cx("flex min-w-0 flex-1 items-center gap-2 text-left", onSelect ? "cursor-pointer" : "cursor-default")}
        >
          {node.tone ? <StatusDot tone={node.tone} /> : null}
          <span className="min-w-0 flex-1 truncate text-[12.5px] text-text">{node.label}</span>
          {node.meta ? <span className="shrink-0 font-mono text-[10px] text-subtle">{node.meta}</span> : null}
        </button>
      </div>
      {hasChildren && open ? (
        <ul role="group">
          {node.children!.map((child) => (
            <TreeRow
              key={child.id}
              node={child}
              depth={depth + 1}
              onSelect={onSelect}
              selectedId={selectedId}
              defaultOpenDepth={defaultOpenDepth}
            />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

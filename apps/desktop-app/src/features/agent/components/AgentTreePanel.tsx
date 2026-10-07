import { useMemo } from "react";
import { compact } from "../../../lib/format";
import { AsyncBoundary, EmptyState, Icon, Skeleton, Tree, type TreeNode } from "../../../shared/ui";
import type { AgentSessionDetail, SubAgentNode } from "../../../shared/types/agent";
import { useAgentSubagents } from "../api";
import { runtimeTone } from "../format";

function toTreeNode(node: SubAgentNode): TreeNode {
  return {
    id: node.id,
    label: node.name,
    meta: compact(node.tokens.total),
    tone: runtimeTone(node.state),
    children: node.children.map(toTreeNode),
  };
}

/** Right pane: Main Agent first, sub-agents nested (section 10). */
export function AgentTreePanel({
  session,
  selectedSubagentId,
  onSelect,
}: {
  session: AgentSessionDetail | undefined;
  selectedSubagentId: string | null;
  onSelect: (node: SubAgentNode | null) => void;
}) {
  const query = useAgentSubagents(session?.id);

  const byId = useMemo(() => {
    const map = new Map<string, SubAgentNode>();
    const walk = (nodes: SubAgentNode[]) => {
      for (const node of nodes) {
        map.set(node.id, node);
        walk(node.children);
      }
    };
    walk(query.data ?? []);
    return map;
  }, [query.data]);

  const treeNodes = useMemo<TreeNode[]>(
    () => [
      {
        id: session?.id ?? "main",
        label: "Main Agent",
        meta: compact(session?.tokens.total ?? null),
        tone: runtimeTone(session?.runtimeState ?? "INITIAL"),
        children: (query.data ?? []).map(toTreeNode),
      },
    ],
    [session, query.data],
  );

  return (
    <div className="flex h-full min-h-0 flex-col bg-surface-1">
      <div className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-2">
        <Icon name="tree" size={13} className="text-muted" />
        <span className="min-w-0 flex-1 text-[12px] font-semibold text-heading">Agent tree</span>
        <span className="font-mono text-[10px] text-subtle">{query.data?.length ?? "—"}</span>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        {session ? (
          <AsyncBoundary query={query} skeleton={<Skeleton count={4} />} errorTitle="Agent tree unavailable">
            {() => (
              <Tree
                nodes={treeNodes}
                selectedId={selectedSubagentId}
                defaultOpenDepth={3}
                onSelect={(node) => onSelect(byId.get(node.id) ?? null)}
              />
            )}
          </AsyncBoundary>
        ) : (
          <EmptyState icon="tree" title="No session selected" description="The agent hierarchy of the active session appears here." />
        )}
      </div>
    </div>
  );
}

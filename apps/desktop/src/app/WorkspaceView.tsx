import { lazy, Suspense } from "react";
import { vi } from "../i18n/vi";
import { useWorkspaceStore } from "../state/workspaceStore";
import { ChatPanel } from "../features/chat/ChatPanel";
import { FileTree } from "../features/workspace/FileTree";
import { SessionList } from "../features/workspace/SessionList";
import { StatusBar } from "../features/workspace/StatusBar";
import { WorkspaceTabs } from "../features/workspace/WorkspaceTabs";

// Monaco is large; load it only when a workspace view is shown so the start
// screen paints quickly (NFR startup < 2 s).
const EditorPane = lazy(() =>
  import("../features/editor/EditorPane").then((module) => ({ default: module.EditorPane })),
);

export function WorkspaceView() {
  const workspaceId = useWorkspaceStore(
    (state) => state.activeWorkspaceId ?? state.order[0],
  );
  const exists = useWorkspaceStore((state) =>
    workspaceId ? state.workspaces[workspaceId] !== undefined : false,
  );

  if (!workspaceId || !exists) {
    return <p className="empty-state">{vi.common.loading}</p>;
  }

  return (
    <div className="workspace-view" data-testid="workspace-view">
      <WorkspaceTabs />
      <div className="workspace-body">
        <aside className="sidebar">
          <FileTree workspaceId={workspaceId} />
          <SessionList workspaceId={workspaceId} />
        </aside>
        <Suspense fallback={<p className="empty-state">{vi.common.loading}</p>}>
          <EditorPane workspaceId={workspaceId} />
        </Suspense>
        <ChatPanel workspaceId={workspaceId} />
      </div>
      <StatusBar workspaceId={workspaceId} />
    </div>
  );
}

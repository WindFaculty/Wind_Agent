import { useState } from "react";
import { vi } from "../../i18n/vi";
import { activeHost, closeWorkspace, openWorkspace } from "../../state/runtime";
import { useWorkspaceStore } from "../../state/workspaceStore";

export function WorkspaceTabs() {
  const workspaces = useWorkspaceStore((state) => state.workspaces);
  const order = useWorkspaceStore((state) => state.order);
  const activeId = useWorkspaceStore((state) => state.activeWorkspaceId);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function openAnother() {
    setBusy(true);
    setError(null);
    try {
      const folder = await activeHost().pickFolder();
      if (folder) await openWorkspace(folder);
    } catch {
      setError(vi.start.openFailed);
    } finally {
      setBusy(false);
    }
  }

  async function close(workspaceId: string) {
    setError(null);
    try {
      await closeWorkspace(workspaceId);
    } catch {
      setError(vi.start.openFailed);
    }
  }

  return (
    <div className="workspace-tabs" data-testid="workspace-tabs">
      <div role="tablist" aria-label={vi.workspace.files} className="workspace-tab-list">
        {order.map((workspaceId) => {
          const workspace = workspaces[workspaceId];
          if (!workspace) return null;
          return (
            <div
              key={workspaceId}
              className={`workspace-tab${workspaceId === activeId ? " is-active" : ""}`}
            >
              <button
                type="button"
                role="tab"
                data-testid="workspace-tab"
                data-workspace-id={workspaceId}
                aria-selected={workspaceId === activeId}
                onClick={() => useWorkspaceStore.getState().setActive(workspaceId)}
                title={workspace.root}
              >
                {workspace.name}
              </button>
              <button
                type="button"
                className="tab-close"
                aria-label={`${vi.workspace.close} ${workspace.name}`}
                onClick={() => void close(workspaceId)}
              >
                ×
              </button>
            </div>
          );
        })}
      </div>
      <button
        type="button"
        className="ghost small"
        data-testid="open-workspace"
        onClick={() => void openAnother()}
        disabled={busy}
      >
        {vi.workspace.openFolder}
      </button>
      {error ? <span className="error-text">{error}</span> : null}
    </div>
  );
}

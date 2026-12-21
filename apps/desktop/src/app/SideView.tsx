import { FolderPlus, RefreshCw, X } from "lucide-react";
import { useState } from "react";
import { vi } from "../i18n/vi";
import { activeHost, closeWorkspace, ensureTree, openWorkspace } from "../state/runtime";
import { useUiStore, type ActivityView } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { Select, type SelectItem } from "../ui/Select";
import { BrowserSideView } from "../features/browser/BrowserSideView";
import { ManagerView } from "../features/manager/ManagerView";
import { ReviewList } from "../features/review/ReviewList";
import { VmAgentsView } from "../features/vm/VmAgentsView";
import { FileTree } from "../features/workspace/FileTree";
import { SessionsView } from "../features/workspace/SessionsView";

const TITLES: Partial<Record<ActivityView, string>> = {
  explorer: vi.shell.activity.explorer,
  sessions: vi.shell.activity.sessions,
  review: vi.shell.activity.review,
  git: vi.git.title,
  browser: vi.shell.activity.browser,
  manager: vi.manager.title,
  vm: vi.shell.activity.vm,
};

function WorkspaceSwitcher({ workspaceId }: { workspaceId: string }) {
  const workspaces = useWorkspaceStore((state) => state.workspaces);
  const order = useWorkspaceStore((state) => state.order);
  const recent = useWorkspaceStore((state) => state.recent);
  const explorer = useUiStore((state) => state.activity === "explorer");
  const [busy, setBusy] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const openIds = new Set(order);
  const closedRecent = recent.filter((workspace) => !openIds.has(workspace.workspace_id));
  const workspaceItems: SelectItem[] = [
    ...order.map((id) => ({
      value: `open:${id}`,
      label: workspaces[id]?.name ?? id,
      testId: "workspace-option",
      dataAttrs: { "data-workspace-id": id },
    })),
    ...(closedRecent.length > 0
      ? [
          {
            label: vi.shell.recentWorkspace,
            options: closedRecent.map((workspace) => ({
              value: `recent:${workspace.workspace_id}`,
              label: workspace.name,
              testId: "workspace-recent-option",
            })),
          },
        ]
      : []),
    {
      value: "__open__",
      label: vi.shell.openWorkspace,
      icon: <FolderPlus size={14} aria-hidden="true" />,
      dividerBefore: true,
    },
  ];

  async function refresh() {
    setBusy(true);
    try {
      const expanded = useWorkspaceStore.getState().workspaces[workspaceId]?.expanded ?? {};
      await ensureTree(workspaceId, "");
      for (const path of Object.keys(expanded)) {
        if (path && expanded[path]) await ensureTree(workspaceId, path);
      }
    } finally {
      setBusy(false);
    }
  }

  async function choose(value: string) {
    setError(null);
    if (value === "__open__") {
      setBusy(true);
      try {
        const folder = await activeHost().pickFolder();
        if (folder) await openWorkspace(folder);
      } catch {
        setError(vi.start.openFailed);
      } finally {
        setBusy(false);
      }
      return;
    }
    if (value.startsWith("open:")) {
      useWorkspaceStore.getState().setActive(value.slice(5));
      return;
    }
    if (value.startsWith("recent:")) {
      const target = recent.find((entry) => entry.workspace_id === value.slice(7));
      if (!target) return;
      setBusy(true);
      try {
        await openWorkspace(target.root);
      } catch {
        setError(vi.start.openFailed);
      } finally {
        setBusy(false);
      }
    }
  }

  async function close() {
    setError(null);
    setBusy(true);
    try {
      await closeWorkspace(workspaceId);
    } catch {
      setError(vi.start.openFailed);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="workspace-switcher">
      <Select
        data-testid="workspace-switcher"
        aria-label={vi.shell.workspaceSwitcher}
        variant="ghost"
        size="sm"
        value={`open:${workspaceId}`}
        disabled={busy}
        options={workspaceItems}
        onOpenChange={setMenuOpen}
        onChange={(next) => void choose(next)}
      />
      {!menuOpen ? (
        <span hidden aria-hidden="true">
          {order.map((id) => (
            <span key={id} data-testid="workspace-option" data-workspace-id={id} />
          ))}
        </span>
      ) : null}
      <button
        type="button"
        className="ghost icon-button"
        data-testid="open-workspace"
        aria-label={vi.shell.openWorkspace}
        title={vi.shell.openWorkspace}
        disabled={busy}
        onClick={() => void choose("__open__")}
      >
        <FolderPlus size={16} aria-hidden="true" />
      </button>
      {explorer ? (
        <button type="button" className="ghost icon-button" disabled={busy}
          aria-label={vi.workspace.refresh} title={vi.workspace.refresh} onClick={() => void refresh()}>
          <RefreshCw size={15} aria-hidden="true" />
        </button>
      ) : null}
      <button
        type="button"
        className="ghost icon-button"
        data-testid="close-workspace"
        aria-label={vi.shell.closeWorkspaceLabel(workspaces[workspaceId]?.name ?? workspaceId)}
        title={vi.shell.closeWorkspace}
        disabled={busy}
        onClick={() => void close()}
      >
        <X size={14} aria-hidden="true" />
      </button>
      {error ? <span className="error-text">{error}</span> : null}
    </div>
  );
}

export function SideView({ workspaceId }: { workspaceId: string }) {
  const activity = useUiStore((state) => state.activity);
  return (
    <aside
      className="side-view"
      aria-label={vi.shell.sideLabel}
      data-testid="side-view"
      data-activity={activity}
    >
      <header className="side-header">
        <h2 className={activity === "explorer" ? "visually-hidden" : "side-title"}>
          {TITLES[activity] ?? vi.shell.activityLabel}
        </h2>
        <WorkspaceSwitcher workspaceId={workspaceId} />
      </header>
      <div className="side-content">
        {activity === "explorer" ? (
          <FileTree key={workspaceId} workspaceId={workspaceId} />
        ) : activity === "sessions" ? (
          <SessionsView key={workspaceId} workspaceId={workspaceId} />
        ) : activity === "review" ? (
          <ReviewList key={workspaceId} workspaceId={workspaceId} />
        ) : activity === "browser" ? (
          <BrowserSideView key={workspaceId} workspaceId={workspaceId} />
        ) : activity === "manager" ? (
          <ManagerView host={activeHost()} />
        ) : activity === "vm" ? (
          <VmAgentsView key={workspaceId} workspaceId={workspaceId} />
        ) : null}
      </div>
    </aside>
  );
}

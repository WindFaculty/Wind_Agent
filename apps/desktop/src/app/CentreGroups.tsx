import { Bot, Columns2, Cpu, File, GitPullRequest, Save, Settings, Terminal, X } from "lucide-react";
import { lazy, Suspense, useState } from "react";
import type { SessionSummary } from "../generated/protocol";
import { vi } from "../i18n/vi";
import { useEditorStore } from "../state/editorStore";
import { createSession, selectSession } from "../state/runtime";
import { useSessionStore } from "../state/sessionStore";
import { useUiStore, type CentreTab } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { ChatPanel } from "../features/chat/ChatPanel";
import { ModelsView } from "../features/models/ModelsView";
import { SettingsView } from "../features/settings/SettingsView";
import { sessionStatus, sessionTitle, statusLabel } from "../features/workspace/sessionGroups";
import { activateCentreTab, closeCentreTab } from "./tabsActions";

const EditorPane = lazy(() =>
  import("../features/editor/EditorPane").then((module) => ({ default: module.EditorPane })),
);
const ReviewView = lazy(() =>
  import("../features/review/ReviewView").then((module) => ({ default: module.ReviewView })),
);

function EmptyCentre({ workspaceId }: { workspaceId: string }) {
  const sessions = useWorkspaceStore(
    (state) => state.workspaces[workspaceId]?.sessions ?? [],
  );
  const records = useSessionStore((state) => state.sessions);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const recent = [...sessions]
    .sort((left, right) => Number(right.updated_ms) - Number(left.updated_ms))
    .slice(0, 5);

  async function create() {
    setBusy(true);
    setError(null);
    try {
      await createSession(workspaceId);
    } catch {
      setError(vi.workspace.newSessionFailed);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="centre-empty" data-testid="centre-empty">
      <h3>{vi.tabs.emptyTitle}</h3>
      <p className="muted">{vi.tabs.emptyHint}</p>
      <button
        type="button"
        className="primary"
        data-testid="new-session"
        disabled={busy}
        onClick={() => void create()}
      >
        {vi.tabs.newSession}
      </button>
      {error ? <p className="error-text">{error}</p> : null}
      {recent.length > 0 ? (
        <>
          <h4>{vi.tabs.recentSessions}</h4>
          <ul className="centre-recent">
            {recent.map((session) => (
              <li key={session.session_id}>
                <button
                  type="button"
                  className="ghost small"
                  data-testid="recent-session"
                  data-session-id={session.session_id}
                  onClick={() => void selectSession(workspaceId, session.session_id)}
                >
                  {sessionTitle(session, records[session.session_id])}
                </button>
              </li>
            ))}
          </ul>
        </>
      ) : null}
    </div>
  );
}

function SessionTabLabel({
  workspaceId,
  tab,
}: {
  workspaceId: string;
  tab: CentreTab;
}) {
  const summary = useWorkspaceStore((state) =>
    state.workspaces[workspaceId]?.sessions.find(
      (session) => session.session_id === tab.ref,
    ),
  );
  const record = useSessionStore((state) => (tab.ref ? state.sessions[tab.ref] : undefined));
  const fallback: SessionSummary = {
    session_id: tab.ref ?? "",
    workspace_id: workspaceId,
    updated_ms: 0,
  };
  const status = sessionStatus(summary ?? fallback, record);
  return (
    <>
      <Bot size={14} aria-hidden="true" />
      <span
        className={`session-status-dot session-status-${status}`}
        title={statusLabel(status)}
        aria-label={statusLabel(status)}
        role="img"
      />
      <span className="centre-tab-text">
        {vi.tabs.session(sessionTitle(summary ?? fallback, record))}
      </span>
    </>
  );
}

function FileTabLabel({ workspaceId, path }: { workspaceId: string; path: string }) {
  const dirty = useEditorStore(
    (state) => state.tabs[`${workspaceId}:${path}`]?.dirty ?? false,
  );
  return (
    <>
      <File size={14} aria-hidden="true" />
      <span className="centre-tab-text">{vi.tabs.file(path.split("/").pop() ?? path)}</span>
      {dirty ? (
        <span className="dirty-dot" title={vi.editor.unsaved} aria-hidden="true" />
      ) : null}
    </>
  );
}

function OutputTabLabel({ tab }: { tab: CentreTab }) {
  const entry = useUiStore((state) => (tab.ref ? state.outputs[tab.ref] : undefined));
  return (
    <>
      <Terminal size={14} aria-hidden="true" />
      <span className="centre-tab-text">
        {entry ? vi.tabs.outputTitle(entry.title) : vi.tabs.output}
      </span>
    </>
  );
}

function OutputTabView({ tab }: { tab: CentreTab }) {
  const entry = useUiStore((state) => (tab.ref ? state.outputs[tab.ref] : undefined));
  if (!entry) return <p className="empty-state">{vi.tabs.outputGone}</p>;
  return (
    <div className="output-view" data-testid="output-view">
      <header className="output-view-header">
        <Terminal size={13} aria-hidden="true" />
        <span>{entry.title}</span>
      </header>
      <pre className="output-content" tabIndex={0}>
        {entry.content}
      </pre>
    </div>
  );
}

function TabLabel({ workspaceId, tab }: { workspaceId: string; tab: CentreTab }) {
  if (tab.kind === "session" && tab.ref) {
    return <SessionTabLabel workspaceId={workspaceId} tab={tab} />;
  }
  if (tab.kind === "file" && tab.ref) {
    return <FileTabLabel workspaceId={workspaceId} path={tab.ref} />;
  }
  if (tab.kind === "output") {
    return <OutputTabLabel tab={tab} />;
  }
  if (tab.kind === "review") {
    return (
      <>
        <GitPullRequest size={14} aria-hidden="true" />
        <span className="centre-tab-text">{vi.tabs.review}</span>
      </>
    );
  }
  if (tab.kind === "models") {
    return (
      <>
        <Cpu size={14} aria-hidden="true" />
        <span className="centre-tab-text">{vi.tabs.models}</span>
      </>
    );
  }
  if (tab.kind === "settings") {
    return (
      <>
        <Settings size={14} aria-hidden="true" />
        <span className="centre-tab-text">{vi.tabs.settings}</span>
      </>
    );
  }
  return <span className="centre-tab-text">{vi.tabs.output}</span>;
}

function CentreTabButton({
  workspaceId,
  groupIndex,
  tab,
  active,
}: {
  workspaceId: string;
  groupIndex: number;
  tab: CentreTab;
  active: boolean;
}) {
  const title =
    tab.kind === "file" && tab.ref
      ? tab.ref.split("/").pop() ?? tab.ref
      : tab.kind === "review"
        ? vi.tabs.review
        : tab.kind === "models"
          ? vi.tabs.models
          : tab.kind === "settings"
            ? vi.tabs.settings
            : tab.kind;
  return (
    <div
      className={`centre-tab${active ? " is-active" : ""}`}
      data-testid="centre-tab"
      data-kind={tab.kind}
      data-ref={tab.ref}
      data-title={title}
      onAuxClick={(event) => {
        if (event.button !== 1) return;
        event.preventDefault();
        closeCentreTab(workspaceId, groupIndex, tab.id);
      }}
    >
      <button
        type="button"
        role="tab"
        aria-selected={active}
        className="centre-tab-label"
        onClick={() => activateCentreTab(workspaceId, groupIndex, tab.id)}
      >
        <TabLabel workspaceId={workspaceId} tab={tab} />
      </button>
      <button
        type="button"
        className="tab-close"
        data-testid="centre-tab-close"
        aria-label={vi.tabs.closeLabel(String(title))}
        onClick={() => closeCentreTab(workspaceId, groupIndex, tab.id)}
      >
        <X size={12} aria-hidden="true" />
      </button>
    </div>
  );
}

function CentreGroupView({
  workspaceId,
  groupIndex,
  fileGroup,
}: {
  workspaceId: string;
  groupIndex: number;
  fileGroup: number;
}) {
  const group = useUiStore((state) => state.groups[groupIndex]);
  const focused = useUiStore((state) => state.focusedGroup === groupIndex);
  const groups = useUiStore((state) => state.groups);
  const locked = useWorkspaceStore(
    (state) => state.workspaces[workspaceId]?.locked ?? false,
  );
  const active = group?.tabs.find((tab) => tab.id === group.activeTabId);
  const editorTabExists = useEditorStore(
    (state) =>
      active?.kind === "file" && active.ref
        ? Boolean(state.tabs[`${workspaceId}:${active.ref}`])
        : false,
  );
  if (!group) return null;
  const sessionTabs = group.tabs.filter((tab) => tab.kind === "session" && tab.ref);
  const editorOpen = active?.kind === "file" && fileGroup === groupIndex;

  function save() {
    window.dispatchEvent(new CustomEvent("windagent:save-file"));
  }

  return (
    <section
      className={`centre-group${focused ? " is-focused" : ""}`}
      data-testid="centre-group"
      aria-label={vi.tabs.group(groupIndex + 1)}
      onMouseDown={() => useUiStore.getState().focusGroup(groupIndex)}
    >
      <div className="centre-tabs" role="tablist" aria-label={vi.tabs.group(groupIndex + 1)}>
        {group.tabs.map((tab) => (
          <CentreTabButton
            key={tab.id}
            workspaceId={workspaceId}
            groupIndex={groupIndex}
            tab={tab}
            active={tab.id === group.activeTabId}
          />
        ))}
        {active?.kind === "file" ? (
          <button
            type="button"
            className="ghost icon-button centre-toolbar-button"
            data-testid="editor-save"
            aria-label={vi.editor.save}
            title={vi.editor.save}
            disabled={locked || !editorTabExists || !editorOpen}
            onClick={save}
          >
            <Save size={14} aria-hidden="true" />
          </button>
        ) : null}
        {groups.length === 1 ? (
          <button
            type="button"
            className="ghost icon-button centre-toolbar-button"
            data-testid="split-right"
            aria-label={vi.tabs.splitRight}
            title={vi.tabs.splitRight}
            onClick={() => useUiStore.getState().splitRight()}
          >
            <Columns2 size={14} aria-hidden="true" />
          </button>
        ) : null}
      </div>
      <div className="centre-content" data-testid="centre-content">
        {group.tabs.length === 0 ? <EmptyCentre workspaceId={workspaceId} /> : null}
        {sessionTabs.map((tab) => (
          <div
            key={tab.id}
            className="centre-panel"
            data-testid="centre-tab-panel"
            hidden={active?.id !== tab.id}
          >
            <ChatPanel workspaceId={workspaceId} sessionId={tab.ref as string} />
          </div>
        ))}
        {editorOpen ? (
          <div className="centre-panel" data-testid="centre-tab-panel">
            <Suspense fallback={<p className="empty-state">{vi.common.loading}</p>}>
              <EditorPane workspaceId={workspaceId} />
            </Suspense>
          </div>
        ) : null}
        {active?.kind === "file" && !editorOpen ? (
          <p className="empty-state">{vi.tabs.fileElsewhere}</p>
        ) : null}
        {active?.kind === "review" ? (
          <div className="centre-panel" data-testid="centre-tab-panel">
            <Suspense fallback={<p className="empty-state">{vi.common.loading}</p>}>
              <ReviewView workspaceId={workspaceId} />
            </Suspense>
          </div>
        ) : null}
        {active?.kind === "models" ? (
          <div className="centre-panel" data-testid="centre-tab-panel">
            <ModelsView />
          </div>
        ) : null}
        {active?.kind === "settings" ? (
          <div className="centre-panel" data-testid="centre-tab-panel">
            <SettingsView workspaceId={workspaceId} />
          </div>
        ) : null}
        {active?.kind === "output" ? (
          <div className="centre-panel" data-testid="centre-tab-panel">
            <OutputTabView tab={active} />
          </div>
        ) : null}
      </div>
    </section>
  );
}

export function CentreGroups({ workspaceId }: { workspaceId: string }) {
  const groups = useUiStore((state) => state.groups);
  const focused = useUiStore((state) => state.focusedGroup);
  const activeOf = (index: number) => {
    const group = groups[index];
    return group?.tabs.find((tab) => tab.id === group.activeTabId);
  };
  const focusedActive = activeOf(focused);
  const fileGroup =
    focusedActive?.kind === "file"
      ? focused
      : groups.findIndex((_, index) => activeOf(index)?.kind === "file");
  return (
    <div className="centre-groups" data-testid="centre-groups">
      {groups.map((_, index) => (
        <CentreGroupView
          key={index}
          workspaceId={workspaceId}
          groupIndex={index}
          fileGroup={fileGroup}
        />
      ))}
    </div>
  );
}

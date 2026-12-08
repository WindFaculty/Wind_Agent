import { useState } from "react";
import { vi } from "../../i18n/vi";
import { createSession, selectSession } from "../../state/runtime";
import { useWorkspaceStore } from "../../state/workspaceStore";

export function SessionList({ workspaceId }: { workspaceId: string }) {
  const sessions = useWorkspaceStore((state) => state.workspaces[workspaceId]?.sessions ?? []);
  const activeSession = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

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

  async function select(sessionId: string) {
    setError(null);
    try {
      await selectSession(workspaceId, sessionId);
    } catch {
      setError(vi.session.loadFailed);
    }
  }

  return (
    <div className="session-list">
      <div className="sidebar-heading-row">
        <h3 className="sidebar-heading">{vi.workspace.sessions}</h3>
        <button
          type="button"
          className="ghost small"
          data-testid="new-session"
          onClick={() => void create()}
          disabled={busy}
        >
          {vi.workspace.newSession}
        </button>
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      {sessions.length === 0 ? (
        <p className="muted">{vi.workspace.noSessions}</p>
      ) : (
        <ul>
          {sessions.map((session) => (
            <li key={session.session_id}>
              <button
                type="button"
                className={`session-item${session.session_id === activeSession ? " is-active" : ""}`}
                data-testid="session-item"
                data-session-id={session.session_id}
                onClick={() => void select(session.session_id)}
              >
                {session.title ?? vi.workspace.sessionFallback}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

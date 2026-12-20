import { Pencil, Play, Plus, Search, Trash2 } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import type { SessionSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import {
  deleteHistorySession,
  renameHistorySession,
  resumeSession,
  searchSessions,
} from "../history/historyActions";
import {
  groupSessions,
  relativeTime,
  sessionsLoadingLabel,
  sessionStatus,
  sessionTitle,
  statusLabel,
  type SessionRow,
} from "./sessionGroups";
import { useHostStore } from "../../state/hostStore";
import { selectReviewSummaries, useReviewStore } from "../../state/reviewStore";
import { createSession, selectSession } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

export function SessionsView({ workspaceId }: { workspaceId: string }) {
  const workspace = useWorkspaceStore((state) => state.workspaces[workspaceId]);
  const activeSession = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const records = useSessionStore((state) => state.sessions);
  const indexState = useHostStore((state) => state.index);
  const reviewSummaries = useReviewStore(
    (state) => selectReviewSummaries(state, workspaceId),
  );
  const [sessions, setSessions] = useState<SessionSummary[]>(
    workspace?.sessions ?? [],
  );
  const [search, setSearch] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

  useEffect(() => {
    if (search.trim().length === 0 && workspace?.sessions !== undefined) {
      setSessions(workspace.sessions);
    }
    if (search.trim().length === 0 && workspace?.sessionsLoading) {
      return;
    }
    const timer = setTimeout(() => {
      setLoading(true);
      void searchSessions(workspaceId, search)
        .then((result) => {
          setSessions(result);
          setError(null);
        })
        .catch(() => setError(vi.sessions.loadFailed))
        .finally(() => setLoading(false));
    }, 180);
    return () => clearTimeout(timer);
  }, [workspaceId, search, workspace?.sessions, workspace?.sessionsLoading]);

  const groups = groupSessions(sessions, records, Date.now());
  const changesBySession = new Map<string, number>();
  for (const summary of reviewSummaries) {
    if (!summary.session_id) continue;
    changesBySession.set(
      summary.session_id,
      (changesBySession.get(summary.session_id) ?? 0) + 1,
    );
  }

  async function startNew() {
    setCreating(true);
    setError(null);
    try {
      await createSession(workspaceId);
    } catch {
      setError(vi.workspace.newSessionFailed);
    } finally {
      setCreating(false);
    }
  }

  async function open(session: SessionSummary) {
    setBusyId(session.session_id);
    setError(null);
    try {
      await selectSession(workspaceId, session.session_id);
    } catch {
      setError(vi.session.loadFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function resume(session: SessionSummary) {
    setBusyId(session.session_id);
    setError(null);
    try {
      await resumeSession(workspaceId, session.session_id);
    } catch {
      setError(vi.history.resumeFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function submitRename(event: FormEvent, session: SessionSummary) {
    event.preventDefault();
    setBusyId(session.session_id);
    setError(null);
    try {
      await renameHistorySession(workspaceId, session.session_id, renameDraft);
      const title = renameDraft.trim();
      setSessions((current) =>
        current.map((entry) =>
          entry.session_id === session.session_id ? { ...entry, title } : entry,
        ),
      );
      setRenamingId(null);
    } catch {
      setError(vi.history.renameFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function remove(session: SessionSummary) {
    setDeletingId(null);
    setBusyId(session.session_id);
    setError(null);
    try {
      await deleteHistorySession(workspaceId, session.session_id);
      setSessions((current) =>
        current.filter((entry) => entry.session_id !== session.session_id),
      );
    } catch {
      setError(vi.history.deleteFailed);
    } finally {
      setBusyId(null);
    }
  }

  function statusDot(row: SessionRow) {
    const status = sessionStatus(row.session, records[row.session.session_id]);
    return (
      <span
        className={`session-status-dot session-status-${status}`}
        title={statusLabel(status)}
        aria-label={statusLabel(status)}
        role="img"
      />
    );
  }

  return (
    <section
      className="sessions-view"
      aria-label={vi.sessions.ariaLabel}
      data-testid="sessions-view"
    >
      <div className="sessions-toolbar">
        <button
          type="button"
          className="sessions-new-btn"
          data-testid="sidebar-new-session"
          disabled={creating}
          onClick={() => void startNew()}
        >
          <Plus size={15} aria-hidden="true" />
          <span>{vi.tabs.newSession}</span>
        </button>
        <label className="tree-filter">
          <span className="visually-hidden">{vi.sessions.search}</span>
          <Search size={14} aria-hidden="true" />
          <input
            type="search"
            value={search}
            placeholder={vi.sessions.searchPlaceholder}
            onChange={(event) => setSearch(event.target.value)}
          />
        </label>
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      {sessions.length === 0 ? (
        (() => {
          const loadingText =
            search.trim().length === 0
              ? sessionsLoadingLabel(
                  indexState,
                  workspace?.sessionsLoading ?? false,
                  loading,
                )
              : loading
                ? vi.sessions.loading
                : null;
          if (loadingText) {
            return (
              <p className="sessions-empty" data-testid="sessions-loading" role="status">
                {loadingText}
              </p>
            );
          }
          return (
            <p className="sessions-empty">
              {search.trim().length === 0 ? vi.sessions.noSessions : vi.sessions.noResults}
            </p>
          );
        })()
      ) : (
        <div role="tree" aria-label={vi.sessions.ariaLabel} className="session-tree">
          {groups.map((group) => (
            <div key={group.key} className="session-group">
              <div className="session-group-head">
                <h4 className="session-group-title">{group.label}</h4>
                <span className="session-group-count">{group.rows.length}</span>
              </div>
              {group.rows.map((row) => {
                const session = row.session;
                const status = sessionStatus(session, records[session.session_id]);
                const changes = changesBySession.get(session.session_id) ?? 0;
                return (
                  <div
                    key={session.session_id}
                    className={`session-row${session.session_id === activeSession ? " is-active" : ""}${deletingId === session.session_id ? " is-confirming" : ""}`}
                    style={row.depth > 0 ? { paddingLeft: `${row.depth * 14}px` } : undefined}
                  >
                    {renamingId === session.session_id ? (
                      <form
                        className="session-rename"
                        onSubmit={(event) => void submitRename(event, session)}
                      >
                        <input
                          value={renameDraft}
                          aria-label={vi.sessions.renamePlaceholder}
                          onChange={(event) => setRenameDraft(event.target.value)}
                          autoFocus
                        />
                        <button type="submit" className="primary small">
                          {vi.editor.save}
                        </button>
                        <button
                          type="button"
                          className="ghost small"
                          onClick={() => setRenamingId(null)}
                        >
                          {vi.models.cancel}
                        </button>
                      </form>
                    ) : (
                      <>
                        <button
                          type="button"
                          className={`session-item${session.session_id === activeSession ? " is-active" : ""}`}
                          data-testid="session-item"
                          data-session-id={session.session_id}
                          disabled={busyId === session.session_id}
                          onClick={() => void open(session)}
                          onDoubleClick={() => {
                            setRenamingId(session.session_id);
                            setRenameDraft(sessionTitle(session, records[session.session_id]));
                          }}
                          title={sessionTitle(session, records[session.session_id])}
                        >
                          {statusDot(row)}
                          <span className="session-title">
                            {sessionTitle(session, records[session.session_id])}
                          </span>
                          <span className="session-meta">
                            <span className="session-meta-text">
                              {statusLabel(status)} · {relativeTime(Number(session.updated_ms), Date.now())}
                            </span>
                            {changes > 0 ? (
                              <span className="session-changes-pill">{vi.sessions.changes(changes)}</span>
                            ) : null}
                          </span>
                        </button>
                        <span className="session-actions">
                          {status === "interrupted" ? (
                            <button
                              type="button"
                              className="ghost icon-button"
                              data-testid="resume-session"
                              aria-label={vi.sessions.resume}
                              title={vi.sessions.resume}
                              onClick={() => void resume(session)}
                              disabled={busyId === session.session_id}
                            >
                              <Play size={12} aria-hidden="true" />
                            </button>
                          ) : null}
                          <button
                            type="button"
                            className="ghost icon-button"
                            data-testid="rename-session"
                            aria-label={vi.sessions.rename}
                            title={vi.sessions.rename}
                            onClick={() => {
                              setRenamingId(session.session_id);
                              setRenameDraft(sessionTitle(session, records[session.session_id]));
                            }}
                          >
                            <Pencil size={12} aria-hidden="true" />
                          </button>
                          {deletingId === session.session_id ? (
                            <span className="session-confirm">
                              <span>{vi.sessions.confirmDelete}</span>
                              <button
                                type="button"
                                className="danger small"
                                data-testid="confirm-delete-session"
                                onClick={() => void remove(session)}
                                disabled={busyId === session.session_id}
                              >
                                {vi.models.confirm}
                              </button>
                              <button
                                type="button"
                                className="ghost small"
                                data-testid="cancel-delete-session"
                                onClick={() => setDeletingId(null)}
                              >
                                {vi.models.cancel}
                              </button>
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="ghost icon-button"
                              data-testid="delete-session"
                              aria-label={vi.sessions.delete}
                              title={vi.sessions.delete}
                              onClick={() => setDeletingId(session.session_id)}
                            >
                              <Trash2 size={12} aria-hidden="true" />
                            </button>
                          )}
                        </span>
                      </>
                    )}
                  </div>
                );
              })}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

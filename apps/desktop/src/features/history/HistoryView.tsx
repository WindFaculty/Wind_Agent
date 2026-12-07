import { useEffect, useMemo, useState } from "react";
import type { SessionSummary, StorageMode } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost, selectSession, setWorkspaceStorage } from "../../state/runtime";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import {
  deleteHistorySession,
  refreshSessionList,
  renameHistorySession,
  resumeSession,
  scanInterruptedSessions,
} from "./historyActions";

const EMPTY_SESSIONS: SessionSummary[] = [];

function formatTime(ms: number): string {
  return new Date(Number(ms)).toLocaleString("vi-VN");
}

export function HistoryView({ workspaceId }: { workspaceId: string }) {
  const workspace = useWorkspaceStore((state) => state.workspaces[workspaceId]);
  const sessions = useWorkspaceStore(
    (state) => state.workspaces[workspaceId]?.sessions ?? EMPTY_SESSIONS,
  );
  const [search, setSearch] = useState("");
  const [interrupted, setInterrupted] = useState<Record<string, string>>({});
  const [scanning, setScanning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [storageBusy, setStorageBusy] = useState(false);
  const [storageMessage, setStorageMessage] = useState<string | null>(null);

  useEffect(() => {
    void refreshSessionList(workspaceId).catch(() => setError(vi.history.loadFailed));
  }, [workspaceId]);

  const sessionKey = sessions.map((session) => session.session_id).join("\n");
  useEffect(() => {
    const ids = sessionKey.length === 0 ? [] : sessionKey.split("\n");
    if (ids.length === 0) {
      setInterrupted({});
      return;
    }
    let live = true;
    setScanning(true);
    void scanInterruptedSessions(activeHost(), ids)
      .then((result) => {
        if (live) setInterrupted(result);
      })
      .catch(() => {
        if (live) setError(vi.history.scanFailed);
      })
      .finally(() => {
        if (live) setScanning(false);
      });
    return () => {
      live = false;
    };
  }, [sessionKey]);

  const filtered = useMemo(() => {
    const query = search.trim().toLowerCase();
    if (query.length === 0) return sessions;
    return sessions.filter((session) =>
      (session.title ?? vi.workspace.sessionFallback).toLowerCase().includes(query),
    );
  }, [sessions, search]);

  async function open(session: SessionSummary) {
    setBusyId(session.session_id);
    setError(null);
    try {
      await selectSession(workspaceId, session.session_id);
      useUiStore.getState().setView("workspace");
    } catch {
      setError(vi.session.loadFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function resume(session: SessionSummary) {
    const interruptedTurnId = interrupted[session.session_id];
    if (!interruptedTurnId) return;
    setBusyId(session.session_id);
    setError(null);
    try {
      await resumeSession(workspaceId, session.session_id, interruptedTurnId);
    } catch {
      setError(vi.history.resumeFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function submitRename(session: SessionSummary) {
    setBusyId(session.session_id);
    setError(null);
    try {
      await renameHistorySession(workspaceId, session.session_id, renameDraft);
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
    } catch {
      setError(vi.history.deleteFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function changeStorage(mode: StorageMode) {
    setStorageBusy(true);
    setStorageMessage(null);
    setError(null);
    try {
      await setWorkspaceStorage(workspaceId, mode);
      setStorageMessage(vi.history.storageChanged);
    } catch {
      setError(vi.history.storageFailed);
    } finally {
      setStorageBusy(false);
    }
  }

  if (!workspace) {
    return <p className="empty-state">{vi.history.noSessions}</p>;
  }

  return (
    <section className="page history-view" aria-label={vi.history.ariaLabel}>
      <header className="page-header">
        <div>
          <h1>{vi.history.title}</h1>
          <p className="muted">{vi.history.lead}</p>
        </div>
        <label className="storage-field">
          <span>{vi.history.storage}</span>
          <select
            value={workspace.storageMode}
            onChange={(event) => void changeStorage(event.target.value as StorageMode)}
            disabled={storageBusy}
          >
            <option value="app_data">{vi.history.storageAppData}</option>
            <option value="workspace">{vi.history.storageWorkspace}</option>
          </select>
        </label>
      </header>

      {error ? <p className="error-text">{error}</p> : null}
      {storageMessage ? <p className="muted">{storageMessage}</p> : null}

      <label className="search-field">
        <span>{vi.history.search}</span>
        <input
          type="search"
          value={search}
          placeholder={vi.history.searchPlaceholder}
          onChange={(event) => setSearch(event.target.value)}
        />
      </label>
      <p className="muted hint">{vi.history.searchGap}</p>
      {scanning ? <p className="muted">{vi.common.loading}</p> : null}
      <p className="muted hint">{vi.history.interruptedGap}</p>

      {filtered.length === 0 ? (
        <p className="empty-state">
          {sessions.length === 0 ? vi.history.noSessions : vi.history.noResults}
        </p>
      ) : (
        <ul className="history-list">
          {filtered.map((session) => {
            const isInterrupted = interrupted[session.session_id] !== undefined;
            return (
              <li key={session.session_id} className="history-row">
                <div className="history-main">
                  {renamingId === session.session_id ? (
                    <form
                      className="rename-form"
                      onSubmit={(event) => {
                        event.preventDefault();
                        void submitRename(session);
                      }}
                    >
                      <input
                        value={renameDraft}
                        onChange={(event) => setRenameDraft(event.target.value)}
                        aria-label={vi.history.renamePlaceholder}
                        autoFocus
                      />
                      <button type="submit" className="primary small" disabled={busyId === session.session_id}>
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
                      <strong>{session.title ?? vi.workspace.sessionFallback}</strong>
                      {isInterrupted ? (
                        <span className="badge badge-interrupted">{vi.history.interrupted}</span>
                      ) : null}
                    </>
                  )}
                  <span className="muted">{vi.history.updated(formatTime(session.updated_ms))}</span>
                </div>
                <div className="history-actions">
                  <button
                    type="button"
                    className="ghost small"
                    onClick={() => void open(session)}
                    disabled={busyId === session.session_id}
                  >
                    {vi.history.open}
                  </button>
                  {isInterrupted ? (
                    <button
                      type="button"
                      className="primary small"
                      onClick={() => void resume(session)}
                      disabled={busyId === session.session_id}
                    >
                      {busyId === session.session_id ? vi.history.resuming : vi.history.resume}
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="ghost small"
                    onClick={() => {
                      setRenamingId(session.session_id);
                      setRenameDraft(session.title ?? "");
                    }}
                  >
                    {vi.history.rename}
                  </button>
                  {deletingId === session.session_id ? (
                    <span className="confirm-row">
                      <span>{vi.history.confirmDelete}</span>
                      <button
                        type="button"
                        className="danger small"
                        onClick={() => void remove(session)}
                        disabled={busyId === session.session_id}
                      >
                        {vi.models.confirm}
                      </button>
                      <button
                        type="button"
                        className="ghost small"
                        onClick={() => setDeletingId(null)}
                      >
                        {vi.models.cancel}
                      </button>
                    </span>
                  ) : (
                    <button
                      type="button"
                      className="ghost small danger"
                      onClick={() => setDeletingId(session.session_id)}
                    >
                      {vi.history.delete}
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

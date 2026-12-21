import { Columns2, GitPullRequest, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import type { Hunk, ReviewConflict } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { activeHost, sendPrompt } from "../../state/runtime";
import {
  EMPTY_NOTES,
  reviewChangeSet,
  selectReviewSummaries,
  useReviewStore,
} from "../../state/reviewStore";
import { useSessionStore } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { relativeTime } from "../workspace/sessionGroups";
import { FileDiff } from "./FileDiff";
import { ReviewNotes } from "./ReviewNotes";
import { reviewTurnTitle } from "./reviewGroups";
import { fileStatusLetter, renameLabel, sourceLabel, reviewStateLabel } from "./stateLabels";

function formatTime(ms: number): string {
  return new Date(Number(ms)).toLocaleString("vi-VN");
}

export function ReviewView({ workspaceId, changesetId, host }: {
  workspaceId: string; changesetId?: string; host?: HostClient;
}) {
  const summaries = useReviewStore((state) => selectReviewSummaries(state, workspaceId));
  const loading = useReviewStore((state) => state.loading[workspaceId] ?? false);
  const error = useReviewStore((state) => state.error[changesetId ?? workspaceId]);
  const target = useUiStore((state) => state.reviewTarget);
  const [selected, setSelected] = useState<string | null>(changesetId ?? target?.changesetId ?? null);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [sideBySide, setSideBySide] = useState(true);
  const [conflicts, setConflicts] = useState<ReviewConflict[]>([]);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);

  const detail = useReviewStore((state) => (selected ? state.details[selected] : undefined));
  const detailLoading = useReviewStore((state) =>
    selected ? (state.loadingDetails[selected] ?? false) : false,
  );
  const summary = summaries.find((candidate) => candidate.changeset_id === selected);
  const record = useSessionStore((state) =>
    summary?.session_id ? state.sessions[summary.session_id] : undefined,
  );
  const notes = useReviewStore((state) =>
    selected ? (state.notes[selected] ?? EMPTY_NOTES) : EMPTY_NOTES,
  );
  const reviewWorkspaceId = detail?.workspace_id ?? workspaceId;
  const workspaceSessions = useWorkspaceStore(
    (state) => state.workspaces[reviewWorkspaceId]?.sessions,
  );

  useEffect(() => {
    if (changesetId) return;
    try {
      void useReviewStore.getState().refresh(activeHost(), workspaceId).catch(() => {});
    } catch {
      // Runtime host is not ready yet.
    }
  }, [workspaceId, changesetId]);

  useEffect(() => {
    if (!changesetId && target?.changesetId) setSelected(target.changesetId);
  }, [target?.changesetId, changesetId]);

  useEffect(() => {
    if (changesetId || summaries.length === 0) return;
    if (selected && summaries.some((entry) => entry.changeset_id === selected)) return;
    const preferred =
      (target?.turnId
        ? summaries.find((entry) => entry.turn_id === target.turnId)
        : undefined) ?? summaries[0];
    if (preferred) setSelected(preferred.changeset_id);
  }, [summaries, selected, target?.turnId, changesetId]);

  useEffect(() => {
    if (!selected) return;
    if (!changesetId && useReviewStore.getState().details[selected]) return;
    try {
      void useReviewStore.getState().get(host ?? activeHost(), selected).catch(() => {});
    } catch {
      // Ignored until the host is ready.
    }
  }, [selected, changesetId, host]);

  useEffect(() => {
    setConflicts([]);
    setMessage(null);
    setSelectedPath(null);
  }, [selected]);

  useEffect(() => {
    if (!selected) return;
    try {
      void useReviewStore
        .getState()
        .loadNotes(host ?? activeHost(), selected)
        .catch(() => {});
    } catch {
      // Host not ready yet.
    }
  }, [selected, host]);

  const files = detail?.files ?? [];

  useEffect(() => {
    if (files.length === 0) return;
    if (selectedPath && files.some((file) => file.path === selectedPath)) return;
    setSelectedPath(files[0]?.path ?? null);
  }, [files, selectedPath]);

  const file = files.find((candidate) => candidate.path === selectedPath) ?? files[0];
  const reviewWorkspace = reviewWorkspaceId;
  const turnId = detail?.turn_id ?? summary?.turn_id;
  const sessionId = detail?.session_id ?? summary?.session_id;
  const title = selected ? reviewTurnTitle(record, turnId) : vi.review.title;
  const meta = selected
    ? vi.review.fileMeta(
        relativeTime(Number(detail?.created_ms ?? summary?.created_ms ?? 0), Date.now()),
        sourceLabel(detail?.source ?? summary?.source ?? "agent"),
      )
    : "";

  async function reviewTurn(action: "keep" | "revert") {
    if (!changesetId && !turnId) return;
    setBusy(true);
    setMessage(null);
    try {
      const result = changesetId
        ? await reviewChangeSet(host ?? activeHost(), reviewWorkspace, changesetId, action)
        : await useReviewStore.getState().review(activeHost(), workspaceId, {
        turn_id: turnId,
        scope: "all",
        targets: [],
        action,
      });
      setConflicts(result.conflicts);
      setMessage(result.conflicts.length > 0 ? vi.review.conflictList : vi.review.actionDone);
    } catch {
      setMessage(vi.review.reviewFailed);
    } finally {
      setBusy(false);
    }
  }

  async function reviewFile(action: "keep" | "revert") {
    if (!selected || !file) return;
    setBusy(true);
    setMessage(null);
    try {
      const result = await useReviewStore.getState().review(host ?? activeHost(), reviewWorkspace, {
        changeset_id: selected,
        scope: "file",
        targets: [file.path],
        action,
      });
      setConflicts(result.conflicts);
      setMessage(result.conflicts.length > 0 ? vi.review.conflictList : vi.review.actionDone);
    } catch {
      setMessage(vi.review.reviewFailed);
    } finally {
      setBusy(false);
    }
  }

  async function reviewHunk(action: "keep" | "revert", hunk: Hunk) {
    if (!selected) return;
    setBusy(true);
    setMessage(null);
    try {
      const result = await useReviewStore.getState().review(host ?? activeHost(), reviewWorkspace, {
        changeset_id: selected,
        scope: "hunk",
        targets: [hunk.hunk_id],
        action,
      });
      setConflicts(result.conflicts);
      setMessage(result.conflicts.length > 0 ? vi.review.conflictList : vi.review.actionDone);
    } catch {
      setMessage(vi.review.reviewFailed);
    } finally {
      setBusy(false);
    }
  }

  const noteSessions: { id: string; title: string }[] = [];
  {
    const seen = new Set<string>();
    const push = (id: string, title?: string) => {
      if (!id || seen.has(id)) return;
      seen.add(id);
      noteSessions.push({ id, title: title && title.length > 0 ? title : id });
    };
    if (sessionId) {
      const summaryTitle = workspaceSessions?.find((entry) => entry.session_id === sessionId)?.title;
      push(sessionId, summaryTitle ?? undefined);
    }
    for (const entry of workspaceSessions ?? []) {
      push(entry.session_id, entry.title ?? undefined);
    }
  }

  const gutterLines: number[] = [];
  {
    const lines = new Set<number>();
    for (const hunk of file?.hunks ?? []) {
      const start = Number(hunk.new_start);
      const count = Number(hunk.new_lines);
      if (count <= 0) continue;
      for (let line = start; line < start + count && lines.size < 200; line += 1) {
        lines.add(line);
      }
    }
    if (lines.size === 0) lines.add(1);
    gutterLines.push(...[...lines].sort((a, b) => a - b));
  }

  async function addNote(input: { startLine: number; endLine: number; body: string }) {
    if (!selected || !file) return;
    setBusy(true);
    setMessage(null);
    try {
      await useReviewStore.getState().addNote(host ?? activeHost(), {
        changeset_id: selected,
        path: file.path,
        start_line: input.startLine,
        end_line: input.endLine,
        side: "new",
        body: input.body,
        request_id: crypto.randomUUID(),
      });
    } catch {
      setMessage(vi.review.notes.saveFailed);
    } finally {
      setBusy(false);
    }
  }

  async function updateNote(noteId: string, body: string) {
    if (!selected) return;
    setBusy(true);
    setMessage(null);
    try {
      await useReviewStore.getState().updateNote(host ?? activeHost(), selected, {
        note_id: noteId,
        body,
        request_id: crypto.randomUUID(),
      });
    } catch {
      setMessage(vi.review.notes.saveFailed);
    } finally {
      setBusy(false);
    }
  }

  async function resolveNote(noteId: string, resolved: boolean) {
    if (!selected) return;
    setBusy(true);
    setMessage(null);
    try {
      await useReviewStore.getState().resolveNote(host ?? activeHost(), selected, {
        note_id: noteId,
        resolved,
        request_id: crypto.randomUUID(),
      });
    } catch {
      setMessage(vi.review.notes.saveFailed);
    } finally {
      setBusy(false);
    }
  }

  async function deleteNote(noteId: string) {
    if (!selected) return;
    setBusy(true);
    setMessage(null);
    try {
      await useReviewStore.getState().deleteNote(host ?? activeHost(), selected, {
        note_id: noteId,
        request_id: crypto.randomUUID(),
      });
    } catch {
      setMessage(vi.review.notes.saveFailed);
    } finally {
      setBusy(false);
    }
  }

  async function sendNotes(targetSessionId: string, prompt: string) {
    setMessage(null);
    try {
      await sendPrompt(targetSessionId, [{ type: "text", text: prompt }]);
      setMessage(vi.review.notes.sent);
    } catch {
      setMessage(vi.review.notes.sendFailed);
    }
  }

  return (
    <section className="review-view" aria-label={vi.review.ariaLabel} data-testid="review-view">
      <header className="review-toolbar">
        <div className="review-title">
          <h2>
            <GitPullRequest size={14} aria-hidden="true" /> {title}
          </h2>
          <p className="muted">{meta}</p>
        </div>
        <div className="review-toolbar-actions">
          <button
            type="button"
            className="ghost small"
            data-testid="review-refresh"
            aria-label={vi.review.refresh}
            title={vi.review.refresh}
            onClick={() => {
              try {
                if (changesetId) void useReviewStore.getState().get(host ?? activeHost(), changesetId);
                else void useReviewStore.getState().refresh(activeHost(), workspaceId);
              } catch {
                // Host not ready.
              }
            }}
          >
            <RefreshCw size={13} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="ghost small"
            data-testid="diff-mode"
            onClick={() => setSideBySide((value) => !value)}
          >
            <Columns2 size={13} aria-hidden="true" />
            {sideBySide ? vi.review.inline : vi.review.sideBySide}
          </button>
          <button
            type="button"
            className="small"
            data-testid="review-keep"
            onClick={() => void reviewTurn("keep")}
            disabled={busy || (changesetId ? !detail : !turnId)}
          >
            {changesetId ? vi.manager.keepChangeSet : vi.review.keepTurn}
          </button>
          <button
            type="button"
            className="ghost small danger"
            data-testid="review-revert"
            onClick={() => void reviewTurn("revert")}
            disabled={busy || (changesetId ? !detail : !turnId)}
          >
            {changesetId ? vi.manager.revertChangeSet : vi.review.revertTurn}
          </button>
        </div>
      </header>

      {error ? <p className="error-text review-message">{vi.review.loadFailed}</p> : null}
      {message ? <p className="muted review-message">{message}</p> : null}

      <div className="review-layout">
        <aside className="review-files" aria-label={vi.review.filesTitle} data-testid="review-file-list">
          <h3 className="review-files-title">{vi.review.filesTitle}</h3>
          {loading && summaries.length === 0 ? (
            <div className="diff-skeleton" aria-busy="true" data-testid="diff-skeleton">
              {Array.from({ length: 5 }, (_, index) => (
                <span key={index} style={{ width: `${60 + index * 8}%` }} />
              ))}
            </div>
          ) : !selected ? (
            <p className="muted">{vi.review.selectionHint}</p>
          ) : detailLoading && !detail ? (
            <div className="diff-skeleton" aria-busy="true" data-testid="diff-skeleton">
              {Array.from({ length: 6 }, (_, index) => (
                <span key={index} style={{ width: `${50 + index * 9}%` }} />
              ))}
            </div>
          ) : files.length === 0 ? (
            <p className="muted">{vi.review.empty}</p>
          ) : (
            <ul className="review-file-list">
              {files.map((candidate) => (
                <li key={candidate.path}>
                  <button
                    type="button"
                    className={`review-file${file?.path === candidate.path ? " is-active" : ""}`}
                    data-testid="review-file"
                    data-path={candidate.path}
                    onClick={() => setSelectedPath(candidate.path)}
                  >
                    <span className={`file-status file-status-${candidate.status}`}>
                      {fileStatusLetter(candidate.status)}
                    </span>
                    <span className="review-file-path" title={renameLabel(candidate) ?? candidate.path}>
                      {renameLabel(candidate) ?? candidate.path}
                    </span>
                    <span className="muted">
                      {vi.review.fileStats(Number(candidate.added), Number(candidate.removed))}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </aside>

        <main className="review-detail">
          {conflicts.length > 0 ? (
            <div className="banner banner-warn" role="alert">
              <strong>{vi.review.conflictList}</strong>
              <ul className="conflict-list">
                {conflicts.map((conflict, index) => (
                  <li key={`${conflict.path}-${conflict.hunk_id ?? index}`}>
                    {conflict.path}: {conflict.reason}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {!selected ? (
            <p className="empty-state">{vi.review.selectionHint}</p>
          ) : detailLoading && !detail ? (
            <div className="diff-skeleton diff-skeleton-large" aria-busy="true" data-testid="diff-skeleton">
              <span />
              <span style={{ width: "72%" }} />
              <span style={{ width: "88%" }} />
              <span style={{ width: "63%" }} />
              <span style={{ width: "94%" }} />
              <span style={{ width: "78%" }} />
            </div>
          ) : file ? (
            <FileDiff
              workspaceId={reviewWorkspace}
              file={file}
              sideBySide={sideBySide}
              conflicts={conflicts}
              busy={busy}
              onKeepFile={() => void reviewFile("keep")}
              onRevertFile={() => void reviewFile("revert")}
              onKeepHunk={(hunk) => void reviewHunk("keep", hunk)}
              onRevertHunk={(hunk) => void reviewHunk("revert", hunk)}
              notes={
                <ReviewNotes
                  notes={notes.filter((note) => note.path === file.path)}
                  gutterLines={gutterLines}
                  sessions={noteSessions}
                  currentSessionId={sessionId}
                  busy={busy}
                  onAdd={(input) => void addNote(input)}
                  onUpdate={(noteId, body) => void updateNote(noteId, body)}
                  onResolve={(noteId, resolved) => void resolveNote(noteId, resolved)}
                  onDelete={(noteId) => void deleteNote(noteId)}
                  onSend={(target, prompt) => void sendNotes(target, prompt)}
                />
              }
            />
          ) : (
            <p className="empty-state">{vi.review.empty}</p>
          )}

          <details className="audit-panel">
            <summary>{vi.review.auditTitle}</summary>
            <dl>
              <dt>{vi.review.auditSource}</dt>
              <dd>{detail ? sourceLabel(detail.source) : vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditSession}</dt>
              <dd>{sessionId ?? vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditTurn}</dt>
              <dd>{turnId ?? vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditToolCall}</dt>
              <dd>{detail?.tool_call_id ?? vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditCreated}</dt>
              <dd>{detail ? formatTime(detail.created_ms) : vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditModel}</dt>
              <dd>
                {detail?.model_ref
                  ? vi.chat.callBadge(detail.model_ref.provider_id, detail.model_ref.model_id)
                  : vi.review.auditUnavailable}
              </dd>
              <dt>{vi.review.auditStatus}</dt>
              <dd>{detail ? detail.status : vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditReviewState}</dt>
              <dd>{detail ? reviewStateLabel(detail.review_state) : vi.review.auditUnavailable}</dd>
              <dt>{vi.review.auditWorkspace}</dt>
              <dd>{detail?.workspace_id ?? vi.review.auditUnavailable}</dd>
            </dl>
          </details>
        </main>
      </div>
    </section>
  );
}

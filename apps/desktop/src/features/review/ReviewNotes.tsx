import { useState } from "react";
import type { ReviewNote } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { buildReviewPrompt, noteLocation } from "./reviewPrompt";

export interface ReviewNotesSession {
  id: string;
  title: string;
}

export interface ReviewNotesProps {
  notes: ReviewNote[];
  /** New-side lines that get a gutter "+" button. */
  gutterLines: number[];
  sessions: ReviewNotesSession[];
  currentSessionId?: string;
  busy?: boolean;
  onAdd(input: { startLine: number; endLine: number; body: string }): void;
  onUpdate(noteId: string, body: string): void;
  onResolve(noteId: string, resolved: boolean): void;
  onDelete(noteId: string): void;
  onSend(sessionId: string, prompt: string): void;
}

/**
 * Line review notes for one file diff: gutter "+" buttons, a range composer,
 * the note list (edit / resolve / delete) and the "Gửi cho agent" menu that
 * sends every unresolved note as a single prompt to the chosen session.
 */
export function ReviewNotes({
  notes,
  gutterLines,
  sessions,
  currentSessionId,
  busy = false,
  onAdd,
  onUpdate,
  onResolve,
  onDelete,
  onSend,
}: ReviewNotesProps) {
  const [composer, setComposer] = useState<{ start: number; end: number } | null>(null);
  const [body, setBody] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [editBody, setEditBody] = useState("");
  const [menuOpen, setMenuOpen] = useState(false);
  const prompt = buildReviewPrompt(notes);

  function openComposer(line: number) {
    setComposer({ start: line, end: line });
    setBody("");
  }

  return (
    <section className="review-notes" data-testid="review-notes" aria-label={vi.review.notes.title}>
      <div className="review-notes-head">
        <h4>{vi.review.notes.title}</h4>
        {prompt ? (
          <div className="review-notes-send">
            <button
              type="button"
              className="small"
              data-testid="review-send"
              aria-label={vi.review.notes.send}
              aria-haspopup="menu"
              aria-expanded={menuOpen}
              disabled={busy}
              onClick={() => setMenuOpen((value) => !value)}
            >
              {vi.review.notes.send}
            </button>
            {menuOpen ? (
              <ul
                className="review-send-menu"
                role="menu"
                data-testid="review-send-menu"
                aria-label={vi.review.notes.chooseSession}
              >
                {sessions.map((session) => (
                  <li key={session.id} role="none">
                    <button
                      type="button"
                      role="menuitem"
                      data-testid="review-send-session"
                      data-session-id={session.id}
                      onClick={() => {
                        setMenuOpen(false);
                        onSend(session.id, prompt);
                      }}
                    >
                      {session.id === currentSessionId
                        ? vi.review.notes.currentSession(session.title)
                        : session.title}
                    </button>
                  </li>
                ))}
              </ul>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className="review-note-gutter" role="group" aria-label={vi.review.notes.gutterLabel}>
        {gutterLines.map((line) => (
          <button
            key={line}
            type="button"
            className="note-gutter-add"
            data-testid="note-gutter-add"
            data-line={line}
            aria-label={vi.review.notes.addAtLine(line)}
            title={vi.review.notes.addAtLine(line)}
            onClick={() => openComposer(line)}
          >
            +
          </button>
        ))}
      </div>

      {composer ? (
        <form
          className="note-composer"
          data-testid="note-composer"
          onSubmit={(event) => {
            event.preventDefault();
            const text = body.trim();
            if (!text || !composer) return;
            const start = Math.max(1, Math.min(composer.start, composer.end));
            const end = Math.max(composer.start, composer.end);
            onAdd({ startLine: start, endLine: end, body: text });
            setComposer(null);
            setBody("");
          }}
        >
          <label>
            {vi.review.notes.rangeLabel}{" "}
            <input
              type="number"
              min={1}
              aria-label={vi.review.notes.startLine}
              value={composer.start}
              onChange={(event) =>
                setComposer({ ...composer, start: Number(event.target.value) || 1 })
              }
            />
          </label>
          <label>
            {vi.review.notes.toLabel}{" "}
            <input
              type="number"
              min={1}
              aria-label={vi.review.notes.endLine}
              value={composer.end}
              onChange={(event) =>
                setComposer({ ...composer, end: Number(event.target.value) || 1 })
              }
            />
          </label>
          <textarea
            aria-label={vi.review.notes.bodyLabel}
            value={body}
            rows={2}
            onChange={(event) => setBody(event.target.value)}
          />
          <button
            type="submit"
            className="small"
            data-testid="note-save"
            disabled={busy || body.trim().length === 0}
          >
            {vi.review.notes.save}
          </button>
          <button type="button" className="ghost small" onClick={() => setComposer(null)}>
            {vi.review.notes.cancel}
          </button>
        </form>
      ) : null}

      {notes.length === 0 ? (
        <p className="muted">{vi.review.notes.empty}</p>
      ) : (
        <ul className="review-note-list" data-testid="review-note-list">
          {notes.map((note) => {
            const at = noteLocation(note);
            return (
              <li
                key={note.id}
                className={`review-note${note.resolved ? " is-resolved" : ""}`}
                data-testid="review-note"
                data-note-id={note.id}
              >
                <div className="review-note-head">
                  <code>{at}</code>
                  <span className="muted">{note.side}</span>
                  {note.anchor.outdated ? (
                    <span className="badge badge-conflict" data-testid="note-outdated">
                      {vi.review.notes.outdated}
                    </span>
                  ) : null}
                  {note.resolved ? (
                    <span className="badge" data-testid="note-resolved">
                      {vi.review.notes.resolved}
                    </span>
                  ) : null}
                  <span className="review-note-actions">
                    <button
                      type="button"
                      className="ghost small"
                      aria-label={vi.review.notes.editLabel(at)}
                      onClick={() => {
                        setEditing(note.id);
                        setEditBody(note.body);
                      }}
                    >
                      {vi.review.notes.edit}
                    </button>
                    <button
                      type="button"
                      className="ghost small"
                      aria-label={
                        note.resolved
                          ? vi.review.notes.reopenLabel(at)
                          : vi.review.notes.resolveLabel(at)
                      }
                      onClick={() => onResolve(note.id, !note.resolved)}
                    >
                      {note.resolved ? vi.review.notes.reopen : vi.review.notes.resolve}
                    </button>
                    <button
                      type="button"
                      className="ghost small danger"
                      aria-label={vi.review.notes.deleteLabel(at)}
                      onClick={() => onDelete(note.id)}
                    >
                      {vi.review.notes.delete}
                    </button>
                  </span>
                </div>
                {editing === note.id ? (
                  <form
                    onSubmit={(event) => {
                      event.preventDefault();
                      const text = editBody.trim();
                      if (!text) return;
                      onUpdate(note.id, text);
                      setEditing(null);
                    }}
                  >
                    <textarea
                      aria-label={vi.review.notes.editBodyLabel(at)}
                      value={editBody}
                      rows={2}
                      onChange={(event) => setEditBody(event.target.value)}
                    />
                    <button
                      type="submit"
                      className="small"
                      disabled={busy || editBody.trim().length === 0}
                    >
                      {vi.review.notes.save}
                    </button>
                    <button
                      type="button"
                      className="ghost small"
                      onClick={() => setEditing(null)}
                    >
                      {vi.review.notes.cancel}
                    </button>
                  </form>
                ) : (
                  <p className="review-note-body">{note.body}</p>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

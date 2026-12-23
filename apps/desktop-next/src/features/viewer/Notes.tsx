import { useState } from "react";
import { useExcerpts } from "@/entities/excerpt";
import { useClient, type ChangeNote, type NoteAnchor } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import css from "./Notes.module.css";
import { anchorText, noteQuote } from "./passage";

interface Props {
  workspaceId: string;
  path: string;
  content: string;
  notes: ChangeNote[];
  current: string | undefined;
  /** Passage a new note is being written on. */
  writing: NoteAnchor | undefined;
  onWritten(): void;
  onReveal(id: string): void;
}

function NewNote({ anchor, workspaceId, path, onWritten }: Pick<Props, "workspaceId" | "path" | "onWritten"> & { anchor: NoteAnchor }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [body, setBody] = useState("");
  return (
    <form
      className={css.note}
      onSubmit={async (event) => {
        event.preventDefault();
        if (await act(() => client.change.note.add({ workspace_id: workspaceId, path, anchor, body: body.trim() }))) onWritten();
      }}
    >
      <blockquote>{anchorText(anchor)}</blockquote>
      <textarea
        autoFocus
        aria-label="Ghi chú"
        placeholder="Bạn muốn đổi gì ở đoạn này?"
        value={body}
        onChange={(event) => setBody(event.target.value)}
      />
      {problem && <p role="alert">{problem}</p>}
      <div>
        <Button type="submit" tone="primary" disabled={busy || body.trim() === ""}>
          Lưu ghi chú
        </Button>
        <Button onClick={onWritten}>Hủy</Button>
      </div>
    </form>
  );
}

export function Notes({ workspaceId, path, content, notes, current, writing, onWritten, onReveal }: Props) {
  const client = useClient();
  const go = useNavigation((navigation) => navigation.go);
  const add = useExcerpts((excerpts) => excerpts.add);
  const { busy, problem, act } = useAction();
  return (
    <aside className={css.notes} aria-label="Ghi chú">
      {writing && <NewNote anchor={writing} workspaceId={workspaceId} path={path} onWritten={onWritten} />}
      {notes.map((note, index) => {
        const { note_id, revision: expected_revision } = note;
        return (
          <article key={note_id} className={css.note} aria-current={note_id === current || undefined}>
            <button type="button" onClick={() => onReveal(note_id)}>
              <b>
                {index + 1}. {note.body}
              </b>
              <span>{note.outdated ? "Đoạn được ghi chú không còn trong file." : anchorText(note.anchor)}</span>
            </button>
            <div>
              <button
                type="button"
                onClick={() => {
                  add({ path, note: note.body, ...noteQuote(note, content) });
                  go("agent");
                }}
              >
                Giao cho agent
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => void act(() => client.change.note.resolve({ note_id, expected_revision, resolved: true }))}
              >
                Xong
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => void act(() => client.change.note.delete({ note_id, expected_revision }))}
              >
                Xóa
              </button>
            </div>
          </article>
        );
      })}
      {problem && <p role="alert">{problem}</p>}
      {notes.length === 0 && !writing && <p>Chọn một đoạn trong file rồi bấm Ghi chú.</p>}
    </aside>
  );
}

import { Columns2, MousePointerClick, StickyNote } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { fileDoc, useDocs, type Area, type Doc } from "@/entities/document";
import { useExcerpts } from "@/entities/excerpt";
import { MAX_LINES, useChanges, useDrafts, useFile } from "@/entities/file";
import { useOpenNotes } from "@/entities/note";
import type { NoteAnchor } from "@/shared/api";
import { formatCount } from "@/shared/lib/format";
import { useNavigation } from "@/shared/navigation";
import { Button, IconButton } from "@/shared/ui/Button";
import { Empty } from "@/shared/ui/Pane";
import { Segmented } from "@/shared/ui/Segmented";
import { Editor } from "./Editor";
import { kindOf } from "./kind";
import { Notes } from "./Notes";
import { anchorOf, type Passage } from "./passage";
import css from "./Viewer.module.css";
import { CompareView } from "./views/CompareView";
import { HtmlView } from "./views/HtmlView";
import { ImageView } from "./views/ImageView";
import { TextView } from "./views/TextView";

type Mode = "view" | "edit" | "compare";
const MODES = [
  ["view", "Xem"],
  ["edit", "Sửa"],
  ["compare", "So sánh"],
] as const;

/** One file: shown the way a reader sees it, with notes, and as text when it is edited. */
export function FileView({ doc, area, onSplit }: {
  doc: Extract<Doc, { kind: "file" }>;
  area: Area;
  /** Shows the file beside this one; absent where there is no second half. */
  onSplit?: (() => void) | undefined;
}) {
  const { id, workspaceId, path } = doc;
  const kind = kindOf(path);
  const state = useFile({ workspaceId, path });
  const all = useOpenNotes(workspaceId);
  const notes = useMemo(() => all.filter((note) => note.path === path), [all, path]);
  const everyChange = useChanges(workspaceId);
  const changes = useMemo(
    () =>
      everyChange
        .filter((change) => change.files.some((file) => file.path === path))
        .toSorted((a, b) => b.created_ms - a.created_ms),
    [everyChange, path],
  );
  const open = useDocs((docs) => docs.open);
  const go = useNavigation((navigation) => navigation.go);
  const add = useExcerpts((excerpts) => excerpts.add);
  const hasDraft = useDrafts((drafts) => drafts.drafts[id] !== undefined);

  const [mode, setMode] = useState<Mode>(hasDraft ? "edit" : "view");
  const [picking, setPicking] = useState(false);
  const [notesOpen, setNotesOpen] = useState<boolean>();
  const [passage, setPassage] = useState<Passage>();
  const [writing, setWriting] = useState<NoteAnchor>();
  const [reveal, setReveal] = useState<{ id: string }>();
  const onSelect = useCallback((next: Passage | undefined) => setPassage(next), []);

  const image = kind === "image";
  const showNotes = !image && (notesOpen ?? notes.length > 0);
  const view = { notes, reveal, onSelect };
  const file = state.status === "ready" ? state.data : undefined;

  return (
    <>
      <div className={css.bar}>
        <span title={path}>{path}</span>
        {kind === "html" && mode === "view" && (
          <IconButton label="Chọn phần tử trên trang" aria-pressed={picking} onClick={() => setPicking(!picking)}>
            <MousePointerClick />
          </IconButton>
        )}
        {!image && (
          <IconButton label="Ghi chú" aria-pressed={showNotes} badge={notes.length} onClick={() => {
              setNotesOpen(!showNotes);
              setWriting(undefined);
            }}>
            <StickyNote />
          </IconButton>
        )}
        {onSplit && (
          <IconButton label="Mở cạnh nhau" onClick={onSplit}>
            <Columns2 />
          </IconButton>
        )}
        {!image && (
          <Segmented
            label="Cách mở file"
            value={mode}
            options={changes.length > 0 || mode === "compare" ? MODES : MODES.slice(0, 2)}
            onChange={(next) => {
              setMode(next);
              setPassage(undefined);
            }}
          />
        )}
      </div>
      <div className={css.split}>
        <div className={css.stage}>
          {image ? (
            <ImageView workspaceId={workspaceId} path={path} />
          ) : mode === "compare" ? (
            <CompareView path={path} changes={changes} />
          ) : !file ? (
            <Empty>
              {state.status === "error" ? (
                <>
                  <p role="alert">{state.error.message}</p>
                  {state.error.code !== "secret_file" && <Button onClick={state.retry}>Thử lại</Button>}
                </>
              ) : (
                "Đang mở file."
              )}
            </Empty>
          ) : mode === "edit" ? (
            file.truncated ? (
              <Empty>
                File dài {formatCount(file.total_lines)} dòng. Ở đây chỉ sửa được file tối đa {formatCount(MAX_LINES)} dòng.
              </Empty>
            ) : (
              <Editor id={id} file={{ workspaceId, path }} disk={file} />
            )
          ) : (
            <>
              {kind === "html" ? (
                <HtmlView
                  {...view}
                  workspaceId={workspaceId}
                  path={path}
                  version={file.version.sha256}
                  picking={picking}
                  onNote={(noteId) => {
                    setNotesOpen(true);
                    setReveal({ id: noteId });
                  }}
                  onNavigate={(next) => open(area, fileDoc(workspaceId, next))}
                />
              ) : (
                <TextView {...view} kind={kind} text={file.content} />
              )}
              {file.truncated && kind !== "html" && (
                <p className={css.cut}>
                  Chỉ hiện {formatCount(MAX_LINES)} dòng đầu trong {formatCount(file.total_lines)} dòng.
                </p>
              )}
              {passage && (
                <div
                  className={css.actions}
                  style={{ top: Math.max(8, passage.rect.y - 48), left: Math.max(8, passage.rect.x) }}
                  // Keeps the selection while the button is pressed.
                  onMouseDown={(event) => event.preventDefault()}
                >
                  <Button
                    onClick={() => {
                      add({ path, quote: passage.quote, ...(passage.range && { range: passage.range }) });
                      setPicking(false);
                      go("agent");
                    }}
                  >
                    Giao cho agent
                  </Button>
                  <Button
                    onClick={() => {
                      setWriting(anchorOf(passage));
                      setNotesOpen(true);
                      setPassage(undefined);
                      setPicking(false);
                    }}
                  >
                    Ghi chú
                  </Button>
                </div>
              )}
            </>
          )}
        </div>
        {showNotes && (
          <Notes
            workspaceId={workspaceId}
            path={path}
            content={file?.content ?? ""}
            notes={notes}
            current={reveal?.id}
            writing={writing}
            onWritten={() => setWriting(undefined)}
            onReveal={(noteId) => setReveal({ id: noteId })}
          />
        )}
      </div>
    </>
  );
}

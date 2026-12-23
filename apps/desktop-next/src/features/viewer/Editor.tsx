import { useState } from "react";
import { saveFile, useDrafts, type FileRef } from "@/entities/file";
import { isApiError, useClient, type FileReadResult } from "@/shared/api";
import { Button } from "@/shared/ui/Button";
import css from "./Viewer.module.css";

/** Edits the text of a file. Nothing is written over a newer version without the user saying so. */
export function Editor({ id, file, disk }: { id: string; file: FileRef; disk: FileReadResult }) {
  const client = useClient();
  const draft = useDrafts((state) => state.drafts[id]);
  const { put, drop } = useDrafts.getState();
  const [saving, setSaving] = useState(false);
  const [problem, setProblem] = useState<string>();
  const outdated = draft !== undefined && draft.base.sha256 !== disk.version.sha256;

  function change(text: string) {
    if (text === disk.content && !outdated) drop(id);
    else put(id, { text, base: draft?.base ?? disk.version });
  }

  async function save() {
    if (!draft || outdated || saving) return;
    setSaving(true);
    setProblem(undefined);
    try {
      const version = await saveFile(client, file, draft.text, draft.base);
      const now = useDrafts.getState().drafts[id];
      // Typing went on while the save ran: what is new stays a draft on the saved version.
      if (now && now.text !== draft.text) put(id, { ...now, base: version });
      else drop(id);
    } catch (error) {
      // On a conflict the new version arrives by event and the banner explains it.
      if (!isApiError(error, "conflict")) setProblem(error instanceof Error ? error.message : String(error));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className={css.editor}>
      {outdated && (
        <div className={css.banner} role="alert">
          <p>File vừa đổi trên đĩa trong lúc bạn sửa. Chưa có gì bị ghi đè.</p>
          <Button onClick={() => drop(id)}>Lấy bản trên đĩa, bỏ phần tôi sửa</Button>
          <Button onClick={() => put(id, { ...draft, base: disk.version })}>Giữ bản của tôi</Button>
        </div>
      )}
      {problem !== undefined && (
        <p className={css.banner} role="alert">
          {problem}
        </p>
      )}
      <textarea
        aria-label={`Nội dung ${file.path}`}
        spellCheck={false}
        value={draft?.text ?? disk.content}
        onChange={(event) => change(event.target.value)}
        onKeyDown={(event) => {
          if (event.key.toLowerCase() !== "s" || !(event.ctrlKey || event.metaKey)) return;
          event.preventDefault();
          void save();
        }}
      />
      <footer className={css.save}>
        <span>{draft ? "Chưa lưu" : "Đã lưu"}</span>
        <Button disabled={!draft} onClick={() => drop(id)}>
          Bỏ thay đổi
        </Button>
        <Button tone="primary" disabled={!draft || outdated || saving} onClick={() => void save()}>
          Lưu
        </Button>
      </footer>
    </div>
  );
}

import { useEffect, useRef, useState } from "react";
import type { ChangeSetFile, Hunk, ReviewConflict } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { languageForPath, monaco } from "../editor/monaco";
import { previewOriginal, reconstructOriginal } from "./diff";

interface FileDiffProps {
  workspaceId: string;
  file: ChangeSetFile;
  sideBySide: boolean;
  conflict?: ReviewConflict;
  conflictingHunks: ReadonlySet<string>;
  busy: boolean;
  onKeepFile(): void;
  onRevertFile(): void;
  onKeepHunk(hunk: Hunk): void;
  onRevertHunk(hunk: Hunk): void;
}

export function FileDiff({
  workspaceId,
  file,
  sideBySide,
  conflict,
  conflictingHunks,
  busy,
  onKeepFile,
  onRevertFile,
  onKeepHunk,
  onRevertHunk,
}: FileDiffProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const [postContent, setPostContent] = useState<string | null>(null);
  const [readError, setReadError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setPostContent(null);
    setReadError(null);
    if (file.status === "deleted") {
      setReadError(vi.review.fileDeleted);
      return () => {
        live = false;
      };
    }
    void activeHost()
      .call("fs/read", { workspace_id: workspaceId, path: file.path })
      .then((result) => {
        if (live) setPostContent(result.content);
      })
      .catch(() => {
        if (live) setReadError(vi.review.readFailed);
      });
    return () => {
      live = false;
    };
  }, [workspaceId, file.path, file.status]);

  useEffect(() => {
    if (postContent === null || !hostRef.current) return;
    const original = reconstructOriginal(postContent, file.hunks);
    const originalText = original ?? previewOriginal(file);
    const originalModel = monaco.editor.createModel(originalText, languageForPath(file.path));
    const modifiedModel = monaco.editor.createModel(postContent, languageForPath(file.path));
    const editor = monaco.editor.createDiffEditor(hostRef.current, {
      automaticLayout: true,
      readOnly: true,
      renderSideBySide: sideBySide,
      minimap: { enabled: false },
      scrollBeyondLastLine: false,
      fontSize: 12,
      renderOverviewRuler: false,
    });
    editor.setModel({ original: originalModel, modified: modifiedModel });
    return () => {
      editor.dispose();
      originalModel.dispose();
      modifiedModel.dispose();
    };
  }, [postContent, sideBySide, file.path, file.hunks]);

  const reconstructFailed = postContent !== null && reconstructOriginal(postContent, file.hunks) === null;

  return (
    <section className="file-diff">
      <header className="file-diff-header">
        <strong className="file-diff-path">{file.path}</strong>
        <span className="badge">{file.status}</span>
        {conflict ? (
          <span className="badge badge-conflict">{vi.review.conflict}</span>
        ) : null}
        <span className="file-diff-actions">
          <button type="button" className="ghost small" onClick={onKeepFile} disabled={busy}>
            {vi.review.keepFile}
          </button>
          <button
            type="button"
            className="ghost small danger"
            onClick={onRevertFile}
            disabled={busy}
          >
            {vi.review.revertFile}
          </button>
        </span>
      </header>
      {conflict ? (
        <p className="error-text file-conflict">{vi.review.conflictReason(file.path)}</p>
      ) : null}
      {reconstructFailed ? <p className="muted file-fallback">{vi.review.diffUnavailable}</p> : null}
      {readError ? (
        <p className="muted file-fallback">{readError}</p>
      ) : (
        <div className="file-diff-host" ref={hostRef} />
      )}
      {file.hunks.length > 0 ? (
        <div className="hunk-list">
          {file.hunks.map((hunk) => {
            const hunkConflict =
              conflictingHunks.has(hunk.hunk_id) ||
              (Boolean(conflict) && conflictingHunks.size === 0);
            return (
              <div
                key={hunk.hunk_id}
                className={`hunk-row${hunkConflict ? " is-conflict" : ""}`}
              >
                <span className="hunk-range">
                  {hunk.old_start}:{hunk.old_lines} → {hunk.new_start}:{hunk.new_lines}
                </span>
                {hunkConflict ? <span className="badge badge-conflict">{vi.review.conflict}</span> : null}
                <pre className="hunk-preview">{hunk.preview}</pre>
                <span className="hunk-actions">
                  <button
                    type="button"
                    className="ghost small"
                    onClick={() => onKeepHunk(hunk)}
                    disabled={busy}
                  >
                    {vi.review.keep}
                  </button>
                  <button
                    type="button"
                    className="ghost small danger"
                    onClick={() => onRevertHunk(hunk)}
                    disabled={busy}
                  >
                    {vi.review.revert}
                  </button>
                </span>
              </div>
            );
          })}
        </div>
      ) : null}
    </section>
  );
}

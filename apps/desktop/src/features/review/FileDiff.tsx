import { type ReactNode, useEffect, useRef, useState } from "react";
import type { ChangeSetFile, Hunk, ReviewConflict } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useResolvedTheme } from "../../state/uiStore";
import { languageForPath, monaco } from "../editor/monaco";
import { readContentRef } from "./blob";
import { previewContent } from "./diff";
import { fileStatusLetter, renameLabel, reviewStateLabel } from "./stateLabels";

interface FileDiffProps {
  workspaceId: string;
  file: ChangeSetFile;
  sideBySide: boolean;
  conflicts: ReviewConflict[];
  busy: boolean;
  onKeepFile(): void;
  onRevertFile(): void;
  onKeepHunk(hunk: Hunk): void;
  onRevertHunk(hunk: Hunk): void;
  notes?: ReactNode;
}

interface DiffContents {
  original: string;
  modified: string;
  fallback: boolean;
}

export function FileDiff({
  workspaceId,
  file,
  sideBySide,
  conflicts,
  busy,
  onKeepFile,
  onRevertFile,
  onKeepHunk,
  onRevertHunk,
  notes,
}: FileDiffProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const [contents, setContents] = useState<DiffContents | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const theme = useResolvedTheme();

  useEffect(() => {
    monaco.editor.setTheme(theme === "light" ? "vs" : "vs-dark");
  }, [theme]);

  useEffect(() => {
    let live = true;
    setContents(null);
    setReadError(null);
    if (file.binary) {
      setReadError(vi.review.binaryFile);
      return () => {
        live = false;
      };
    }
    void (async () => {
      try {
        const host = activeHost();
        let original: string | null = null;
        if (file.pre_content_ref) {
          original = await readContentRef(host, file.pre_content_ref);
        } else if (file.status === "added") {
          original = "";
        }
        let modified: string | null = null;
        if (file.post_content_ref) {
          modified = await readContentRef(host, file.post_content_ref);
        } else if (file.status === "deleted") {
          modified = "";
        }
        if (!live) return;
        if (original !== null && modified !== null) {
          setContents({ original, modified, fallback: false });
        } else {
          setContents({
            original: previewContent(file),
            modified: previewContent(file),
            fallback: true,
          });
        }
      } catch {
        if (live) setReadError(vi.review.readFailed);
      }
    })();
    return () => {
      live = false;
    };
  }, [workspaceId, file]);

  useEffect(() => {
    if (!contents || !hostRef.current) return;
    const originalModel = monaco.editor.createModel(
      contents.original,
      languageForPath(file.path),
    );
    const modifiedModel = monaco.editor.createModel(
      contents.modified,
      languageForPath(file.path),
    );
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
  }, [contents, sideBySide, file.path]);

  const fileConflict = conflicts.find((conflict) => conflict.path === file.path);
  const showingSkeleton = contents === null && readError === null && !file.binary;

  return (
    <section className="file-diff" data-testid="file-diff" data-path={file.path}>
      <header className="file-diff-header">
        {file.old_path ? (
          <strong className="file-diff-path">{renameLabel(file)}</strong>
        ) : (
          <strong className="file-diff-path">{file.path}</strong>
        )}
        <span className="badge file-diff-status">{fileStatusLetter(file.status)}</span>
        <span className={`badge review-state-${file.review_state}`}>
          {reviewStateLabel(file.review_state)}
        </span>
        {fileConflict ? (
          <span className="badge badge-conflict">{vi.review.conflict}</span>
        ) : null}
        <span className="muted">{vi.review.fileStats(Number(file.added), Number(file.removed))}</span>
        <span className="file-diff-actions">
          <button type="button" className="ghost small" data-testid="file-keep" onClick={onKeepFile} disabled={busy}>
            {vi.review.keepFile}
          </button>
          <button
            type="button"
            className="ghost small danger"
            data-testid="file-revert"
            onClick={onRevertFile}
            disabled={busy}
          >
            {vi.review.revertFile}
          </button>
        </span>
      </header>
      {fileConflict ? (
        <p className="error-text file-conflict">
          {vi.review.conflictReason(file.path)}
          {fileConflict.reason ? ` — ${fileConflict.reason}` : ""}
        </p>
      ) : null}
      {contents?.fallback ? (
        <p className="muted file-fallback">{vi.review.diffUnavailable}</p>
      ) : null}
      {readError ? (
        <p className="muted file-fallback">{readError}</p>
      ) : showingSkeleton ? (
        <div className="diff-skeleton" aria-busy="true" data-testid="diff-skeleton" aria-label={vi.review.skeletonLabel}>
          {Array.from({ length: 8 }, (_, index) => (
            <span key={index} style={{ width: `${55 + ((index * 17) % 40)}%` }} />
          ))}
        </div>
      ) : (
        <div className="file-diff-host" ref={hostRef} />
      )}
      {file.hunks.length > 0 ? (
        <div className="hunk-list">
          {file.hunks.map((hunk) => {
            const hunkConflict = conflicts.find(
              (conflict) => conflict.hunk_id === hunk.hunk_id,
            );
            return (
              <div
                key={hunk.hunk_id}
                className={`hunk-row${hunkConflict ? " is-conflict" : ""}`}
                data-testid="hunk-row"
                data-hunk-id={hunk.hunk_id}
              >
                <div className="hunk-head">
                  <span className="hunk-range">
                    {hunk.old_start}:{hunk.old_lines} → {hunk.new_start}:{hunk.new_lines}
                  </span>
                  <span className={`badge review-state-${hunk.review_state}`}>
                    {reviewStateLabel(hunk.review_state)}
                  </span>
                  {hunkConflict ? (
                    <span className="badge badge-conflict">{vi.review.conflict}</span>
                  ) : null}
                  <span className="hunk-actions">
                    <button
                      type="button"
                      className="ghost small"
                      data-testid="hunk-keep"
                      onClick={() => onKeepHunk(hunk)}
                      disabled={busy}
                    >
                      {vi.review.keep}
                    </button>
                    <button
                      type="button"
                      className="ghost small danger"
                      data-testid="hunk-revert"
                      onClick={() => onRevertHunk(hunk)}
                      disabled={busy}
                    >
                      {vi.review.revert}
                    </button>
                  </span>
                </div>
                <pre className="hunk-preview">{hunk.preview}</pre>
                {hunkConflict?.reason ? (
                  <span className="hunk-conflict-reason error-text">{hunkConflict.reason}</span>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}
      {notes}
    </section>
  );
}

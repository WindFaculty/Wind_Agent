import type {
  WorktreeCleanupApplyResult,
  WorktreeCleanupEntry,
  WorktreeCleanupPreviewResult,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { ModalDialog } from "../extensions/ModalDialog";
import { formatAge, formatBytes } from "./worktreeActions";

function sizeText(item: WorktreeCleanupEntry): string {
  const text = formatBytes(item.size_bytes);
  return item.size_partial ? vi.worktrees.sizePartial(text) : text;
}

function keptReason(reason?: string): string {
  const labels = vi.worktrees.preview.keptReasons as Record<string, string>;
  return labels[reason ?? ""] ?? reason ?? vi.worktrees.errors.actionFailed;
}

export function WorktreeCleanupResult({
  result,
  onClose,
}: {
  result: WorktreeCleanupApplyResult;
  onClose: () => void;
}) {
  const strings = vi.worktrees;
  const empty =
    result.deleted.length === 0 && result.kept.length === 0 && result.failed.length === 0;
  return (
    <div className="wt-dialog-body" data-testid="wt-cleanup-result">
      <h4>{strings.result.title}</h4>
      {empty ? <p className="muted">{strings.result.empty}</p> : null}
      {result.deleted.length > 0 ? (
        <>
          <p role="status">{strings.result.deleted(result.deleted.length)}</p>
          <ul className="wt-list" aria-label={strings.result.deleted(result.deleted.length)}>
            {result.deleted.map((id) => (
              <li key={id} data-wt-deleted={id}>
                <code>{id}</code>
              </li>
            ))}
          </ul>
        </>
      ) : null}
      {result.kept.length > 0 ? (
        <>
          <p>{strings.result.kept(result.kept.length)}</p>
          <ul className="wt-list" aria-label={strings.result.kept(result.kept.length)}>
            {result.kept.map((entry) => (
              <li key={entry.worktree_id} data-wt-kept={entry.worktree_id}>
                <code>{entry.worktree_id}</code>{" "}
                <span className="orch-badge orch-badge-warn">{keptReason(entry.reason)}</span>
                {entry.unmerged_commits ? (
                  <span> · {strings.git.ahead(entry.unmerged_commits)}</span>
                ) : null}
                {entry.branch ? <span> · {strings.git.branch(entry.branch)}</span> : null}
                {entry.head_sha ? <span> · <code>{entry.head_sha.slice(0, 12)}</code></span> : null}
                {(entry.unmerged_subjects?.length ?? 0) > 0 ? (
                  <p className="muted">
                    {strings.preview.unmergedSubjects(entry.unmerged_subjects ?? [])}
                  </p>
                ) : null}
              </li>
            ))}
          </ul>
        </>
      ) : null}
      {result.failed.length > 0 ? (
        <>
          <p role="alert" className="error-text">
            {strings.result.failed(result.failed.length)}
          </p>
          <ul className="wt-list" aria-label={strings.result.failed(result.failed.length)}>
            {result.failed.map((entry) => (
              <li key={entry.worktree_id}>
                <code>{entry.worktree_id}</code> · {entry.error}
              </li>
            ))}
          </ul>
        </>
      ) : null}
      <div className="ext-dialog-actions">
        <button type="button" className="primary" onClick={onClose}>
          {strings.result.close}
        </button>
      </div>
    </div>
  );
}

export function WorktreeCleanupDialog({
  preview,
  busy,
  error,
  result,
  onConfirm,
  onClose,
}: {
  preview: WorktreeCleanupPreviewResult;
  busy: boolean;
  error?: string;
  result?: WorktreeCleanupApplyResult;
  onConfirm: () => void;
  onClose: () => void;
}) {
  const strings = vi.worktrees;
  const eligible = preview.entries.filter((item) => item.eligible);
  const kept = preview.entries.filter((item) => !item.eligible);
  return (
    <ModalDialog
      title={strings.preview.title}
      busy={busy}
      onClose={onClose}
      className="ext-dialog manager-wide-dialog wt-dialog"
      testId="wt-cleanup-dialog"
    >
      {result ? (
        <WorktreeCleanupResult result={result} onClose={onClose} />
      ) : (
        <div className="wt-dialog-body">
          <p className="muted">{strings.preview.confirmHint}</p>
          <p>
            <strong>{strings.preview.eligible(eligible.length)}</strong> ·{" "}
            {strings.preview.totalSize(formatBytes(preview.total_eligible_bytes))}
          </p>
          {eligible.length === 0 ? (
            <p className="muted">{strings.preview.noneEligible}</p>
          ) : (
            <ul className="wt-list" aria-label={strings.preview.eligible(eligible.length)}>
              {eligible.map((item) => (
                <li key={item.worktree_id} className="wt-item" data-wt-id={item.worktree_id}>
                  <code>{item.worktree_id}</code>{" "}
                  <span className="muted wt-path">{item.path}</span>
                  <div className="wt-meta">
                    <span className="orch-badge orch-badge-muted">
                      {strings.states[item.state]}
                    </span>
                    <span>{formatAge(item.age_ms)}</span>
                    <span>{sizeText(item)}</span>
                    {item.target_skipped ? (
                      <span className="muted">{strings.targetExcluded}</span>
                    ) : null}
                  </div>
                  {item.git?.dirty ? (
                    <p className="error-text" role="alert">
                      {strings.preview.dirtyWarning}
                    </p>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
          {kept.length > 0 ? (
            <>
              <h4>{strings.preview.kept(kept.length)}</h4>
              <ul className="wt-list" aria-label={strings.preview.kept(kept.length)}>
                {kept.map((item) => (
                  <li key={item.worktree_id} className="wt-item" data-wt-kept={item.worktree_id}>
                    <code>{item.worktree_id}</code>{" "}
                    <span className="orch-badge orch-badge-warn">
                      {keptReason(item.keep_reason)}
                    </span>
                    <div className="wt-meta">
                      {item.git?.unmerged_commits ? (
                        <span>{strings.git.ahead(item.git.unmerged_commits)}</span>
                      ) : null}
                      {item.git?.branch ? (
                        <span>{strings.git.branch(item.git.branch)}</span>
                      ) : null}
                      {item.git?.head_sha ? <code>{item.git.head_sha.slice(0, 12)}</code> : null}
                    </div>
                    {item.git?.unmerged_subjects?.length ? (
                      <p className="muted">
                        {strings.preview.unmergedSubjects(item.git.unmerged_subjects)}
                      </p>
                    ) : null}
                    {item.git?.dirty && item.keep_reason === "dirty" ? (
                      <p className="muted">{strings.preview.dirtyKeptWarning}</p>
                    ) : null}
                  </li>
                ))}
              </ul>
            </>
          ) : null}
          {error ? (
            <p role="alert" className="error-text">
              {error}
            </p>
          ) : null}
          <div className="ext-dialog-actions">
            <button type="button" disabled={busy} onClick={onClose}>
              {strings.preview.cancel}
            </button>
            <button
              type="button"
              className="danger"
              disabled={busy || eligible.length === 0}
              onClick={onConfirm}
            >
              {busy ? vi.common.loading : strings.preview.confirm(eligible.length)}
            </button>
          </div>
        </div>
      )}
    </ModalDialog>
  );
}

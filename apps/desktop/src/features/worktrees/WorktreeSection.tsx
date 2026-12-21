import { useEffect, useRef, useState } from "react";
import type {
  WorktreeCleanupApplyResult,
  WorktreeCleanupPreviewResult,
  WorktreeState,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { LoadState, noParams, useManagerQuery } from "../manager/managerQuery";
import { OrchestrationRunDialog } from "../orchestration/OrchestrationRunDialog";
import {
  CLEANUP_STATES,
  applyCleanup,
  buildPreviewParams,
  defaultCleanupRules,
  formatAge,
  formatBytes,
  previewCleanup,
  worktreeError,
  type CleanupRulesDraft,
} from "./worktreeActions";
import { WorktreeCleanupDialog } from "./WorktreeCleanupDialog";

function stateTone(state: WorktreeState): string {
  switch (state) {
    case "leftover":
      return "warn";
    case "ready":
      return "accent";
    case "merging":
    case "creating":
      return "warn";
    default:
      return "muted";
  }
}

export function WorktreeSection({
  host,
  onOpenRun,
}: {
  host: HostClient;
  onOpenRun?: (runId: string) => void;
}) {
  const strings = vi.worktrees;
  const activeWorkspaceId = useWorkspaceStore((state) => state.activeWorkspaceId);
  const query = useManagerQuery(host, "worktree/list", noParams);
  const [rules, setRules] = useState<CleanupRulesDraft>(defaultCleanupRules);
  const [formError, setFormError] = useState<string>();
  const [preview, setPreview] = useState<WorktreeCleanupPreviewResult>();
  const [result, setResult] = useState<WorktreeCleanupApplyResult>();
  const [dialogError, setDialogError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [openOrchRunId, setOpenOrchRunId] = useState<string>();
  const opener = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!preview && !result && opener.current?.isConnected) {
      opener.current.focus();
      opener.current = null;
    }
  }, [preview, result]);

  async function startPreview() {
    if (busy) return;
    setFormError(undefined);
    const built = buildPreviewParams(rules);
    if (!built.params) {
      setFormError(built.error);
      return;
    }
    setBusy(true);
    try {
      const next = await previewCleanup(host, built.params);
      opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setPreview(next);
      setResult(undefined);
      setDialogError(undefined);
    } catch (error) {
      setFormError(worktreeError(error));
    } finally {
      setBusy(false);
    }
  }

  async function confirmApply() {
    if (busy || !preview) return;
    setBusy(true);
    setDialogError(undefined);
    try {
      const applied = await applyCleanup(host, preview.preview_token, preview.eligible_ids);
      setResult(applied);
      query.reload();
    } catch (error) {
      setDialogError(worktreeError(error));
      query.reload();
    } finally {
      setBusy(false);
    }
  }

  function closeDialog() {
    setPreview(undefined);
    setResult(undefined);
    setDialogError(undefined);
  }

  function toggleState(state: (typeof CLEANUP_STATES)[number], checked: boolean) {
    setRules((current) => ({
      ...current,
      states: checked
        ? [...current.states, state]
        : current.states.filter((item) => item !== state),
    }));
  }

  return (
    <section aria-label={strings.title} data-testid="worktree-section">
      <div className="wt-head">
        <h3>{strings.title}</h3>
        <button type="button" className="small" onClick={query.reload}>
          {strings.reload}
        </button>
      </div>
      <form
        className="wt-rules"
        onSubmit={(event) => {
          event.preventDefault();
          void startPreview();
        }}
      >
        <h4>{strings.rules.title}</h4>
        <label className="wt-field">
          <span>{strings.rules.olderThanDays}</span>
          <input
            type="number"
            min={0}
            step={1}
            value={rules.olderThanDays}
            aria-label={strings.rules.olderThanDays}
            onChange={(event) =>
              setRules((current) => ({ ...current, olderThanDays: event.target.value }))
            }
          />
        </label>
        <p className="muted attention-hint">{strings.rules.olderThanDaysHint}</p>
        <fieldset className="wt-states">
          <legend>{strings.rules.states}</legend>
          {CLEANUP_STATES.map((state) => (
            <label key={state}>
              <input
                type="checkbox"
                checked={rules.states.includes(state)}
                onChange={(event) => toggleState(state, event.target.checked)}
              />
              <span>{strings.states[state]}</span>
            </label>
          ))}
        </fieldset>
        <label className="wt-dirty-option">
          <input
            type="checkbox"
            checked={rules.includeDirty}
            onChange={(event) =>
              setRules((current) => ({ ...current, includeDirty: event.target.checked }))
            }
          />
          <span>{strings.rules.includeDirty}</span>
        </label>
        {rules.includeDirty ? (
          <p className="error-text" role="status">
            {strings.rules.includeDirtyWarning}
          </p>
        ) : null}
        {formError ? (
          <p role="alert" className="error-text">
            {formError}
          </p>
        ) : null}
        <button type="submit" className="small primary" disabled={busy}>
          {busy && !preview ? vi.common.loading : strings.rules.preview}
        </button>
      </form>
      {!query.data ? (
        query.error ? (
          <LoadState label={strings.title} error={query.error} reload={query.reload} />
        ) : (
          <p role="status">{strings.loading}</p>
        )
      ) : query.data.worktrees.length === 0 ? (
        <p className="muted">{strings.empty}</p>
      ) : (
        <ul className="manager-list wt-list" aria-label={strings.title}>
          {query.data.worktrees.map((item) => (
            <li key={item.worktree_id} className="wt-row" data-wt-id={item.worktree_id}>
              <div className="wt-row-head">
                <strong>{item.worktree_id}</strong>
                <span className={`orch-badge orch-badge-${stateTone(item.state)}`}>
                  {strings.states[item.state]}
                </span>
                {item.in_use ? (
                  <span className="orch-badge orch-badge-accent">{strings.inUse}</span>
                ) : null}
              </div>
              <p className="muted wt-path">
                <code>{item.path}</code>
              </p>
              <p className="wt-meta">
                <span>{formatAge(item.age_ms)}</span>
                {item.exists ? (
                  <span>
                    {item.size_partial
                      ? strings.sizePartial(formatBytes(item.size_bytes))
                      : formatBytes(item.size_bytes)}
                  </span>
                ) : (
                  <span>{strings.git.missing}</span>
                )}
                {item.target_skipped ? (
                  <span className="muted">{strings.targetExcluded}</span>
                ) : null}
              </p>
              {item.git ? (
                <p className="wt-meta">
                  {item.git.dirty ? (
                    <span className="error-text">
                      {strings.git.dirty(item.git.changed_files, item.git.untracked_files)}
                    </span>
                  ) : (
                    <span>{strings.git.clean}</span>
                  )}
                  {item.git.unmerged_commits > 0 ? (
                    <span className="error-text">
                      {strings.git.ahead(item.git.unmerged_commits)}
                    </span>
                  ) : null}
                  <span>
                    {item.git.branch
                      ? strings.git.branch(item.git.branch)
                      : strings.git.detached}
                  </span>
                  <code>{item.git.head_sha.slice(0, 12)}</code>
                </p>
              ) : null}
              <p className="wt-meta">
                {item.run_id ? (
                  <>
                    <span>{strings.source.run(item.run_id)}</span>
                    {onOpenRun ? (
                      <button
                        type="button"
                        className="small"
                        aria-label={strings.openRunLabel(item.run_id)}
                        onClick={() => onOpenRun(item.run_id!)}
                      >
                        {strings.openRun}
                      </button>
                    ) : null}
                  </>
                ) : null}
                {item.orch_run_id ? (
                  <>
                    <span>
                      {strings.source.orch(item.orch_run_id, item.orch_dispatch_id ?? "")}
                    </span>
                    <button
                      type="button"
                      className="small"
                      aria-label={strings.openOrchRunLabel(item.orch_run_id)}
                      onClick={() => setOpenOrchRunId(item.orch_run_id!)}
                    >
                      {strings.openRun}
                    </button>
                  </>
                ) : null}
                {!item.run_id && !item.orch_run_id ? (
                  <span className="muted">{strings.source.none}</span>
                ) : null}
              </p>
            </li>
          ))}
        </ul>
      )}
      {preview ? (
        <WorktreeCleanupDialog
          preview={preview}
          busy={busy}
          error={dialogError}
          result={result}
          onConfirm={() => void confirmApply()}
          onClose={closeDialog}
        />
      ) : null}
      {openOrchRunId ? (
        <OrchestrationRunDialog
          host={host}
          runId={openOrchRunId}
          workspaceId={activeWorkspaceId ?? ""}
          onClose={() => setOpenOrchRunId(undefined)}
        />
      ) : null}
    </section>
  );
}

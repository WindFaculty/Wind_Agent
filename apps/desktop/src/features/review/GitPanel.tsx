import { useEffect, useState } from "react";
import type {
  GitCiRun,
  GitCommitResult,
  GitPushResult,
  GitStatusResult,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { isFree, useEnabledModels } from "../../state/catalogStore";
import { useGitStore } from "../../state/gitStore";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import { useUiStore } from "../../state/uiStore";

export interface GitPanelProps {
  workspaceId: string;
  host?: HostClient;
  onOpenSession?: (sessionId: string) => void;
}

export interface GitPanelFlagsInput {
  status?: GitStatusResult;
  commitResult?: GitCommitResult;
  pushResult?: GitPushResult;
  aiEnabled: boolean;
  modelAvailable: boolean;
  orchestrationEnabled: boolean;
  prBase: string;
}

export interface GitPanelFlags {
  canUseAi: boolean;
  stagedCount: number;
  hookFailed: boolean;
  canGenerateCommit: boolean;
  canFixCommit: boolean;
  hasOperation: boolean;
  canShowResolve: boolean;
  canContinue: boolean;
  continueDisabled: boolean;
  showForceAction: boolean;
  canGeneratePr: boolean;
  canShowCiFix: boolean;
}

/** Pure visibility rules for each Git action button (hidden per button). */
export function gitPanelFlags(input: GitPanelFlagsInput): GitPanelFlags {
  const status = input.status;
  const stagedCount = status?.staged.length ?? 0;
  const conflicts = status?.conflicts ?? [];
  const operation = status?.operation;
  const branch = status?.branch;
  const hookFailed =
    input.commitResult?.hook_failed === true || status?.commit_failure !== undefined;
  const prBranchReady =
    branch !== undefined &&
    input.prBase.trim().length > 0 &&
    input.prBase.trim() !== branch;
  return {
    canUseAi: input.aiEnabled && input.modelAvailable,
    stagedCount,
    hookFailed,
    canGenerateCommit: stagedCount > 0 && input.aiEnabled && input.modelAvailable,
    canFixCommit: hookFailed && input.aiEnabled && input.modelAvailable,
    hasOperation: operation !== undefined,
    canShowResolve:
      operation !== undefined &&
      conflicts.length > 0 &&
      input.aiEnabled &&
      input.modelAvailable,
    canContinue: operation !== undefined,
    continueDisabled: operation !== undefined && conflicts.length > 0,
    showForceAction: input.pushResult?.rejected === true,
    canGeneratePr: prBranchReady && input.aiEnabled && input.modelAvailable,
    canShowCiFix: input.orchestrationEnabled && input.aiEnabled && input.modelAvailable,
  };
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function GitPanel({ workspaceId, host, onOpenSession }: GitPanelProps) {
  const status = useGitStore((state) => state.status[workspaceId]);
  const commitResult = useGitStore((state) => state.commitResult[workspaceId]);
  const pushResult = useGitStore((state) => state.pushResult[workspaceId]);
  const ci = useGitStore((state) => state.ci[workspaceId]);
  const ciLog = useGitStore((state) => state.ciLog[workspaceId]);
  const busy = useGitStore((state) => state.busy[workspaceId]) ?? false;
  const generating = useGitStore((state) => state.generating[workspaceId]) ?? false;
  const error = useGitStore((state) => state.error[workspaceId]);
  const settings = useSettingsStore((state) => state.settings);
  const models = useEnabledModels();

  const [message, setMessage] = useState("");
  const [prBase, setPrBase] = useState("main");
  const [prTitle, setPrTitle] = useState("");
  const [prBody, setPrBody] = useState("");
  const [warnings, setWarnings] = useState<string[]>([]);
  const [notice, setNotice] = useState<string | null>(null);
  const [selectedRun, setSelectedRun] = useState<string | null>(null);
  const [confirmForce, setConfirmForce] = useState(false);
  const [creatingTask, setCreatingTask] = useState(false);

  const gitAi = settings.git_ai;
  const aiEnabled = gitAi?.enabled !== false;
  const aiModelAvailable =
    gitAi?.model_ref !== undefined || models.some((model) => isFree(model));
  const orchestrationEnabled = settings.orchestration?.enabled === true;

  const staged = status?.staged ?? [];
  const unstaged = status?.unstaged ?? [];
  const untracked = status?.untracked ?? [];
  const conflicts = status?.conflicts ?? [];
  const operation = status?.operation ?? undefined;
  const hasOperation = operation !== undefined;
  const pushRejected = pushResult?.rejected === true;

  function client(): HostClient {
    return host ?? activeHost();
  }

  function openSession(sessionId: string) {
    if (onOpenSession) {
      onOpenSession(sessionId);
      return;
    }
    try {
      useUiStore.getState().openSessionTab(workspaceId, sessionId);
    } catch {
      // The layout store is available in the app; ignore in isolated views.
    }
  }

  useEffect(() => {
    try {
      const current = client();
      void useGitStore.getState().refresh(current, workspaceId);
    } catch {
      // Host not connected yet.
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workspaceId, host]);

  async function refresh() {
    try {
      const current = client();
      await useGitStore.getState().refresh(current, workspaceId);
      await useGitStore.getState().loadCi(current, workspaceId);
    } catch (failure) {
      setNotice(errorMessage(failure));
    }
  }

  async function commit() {
    if (!message.trim()) return;
    setNotice(null);
    try {
      await useGitStore.getState().commit(client(), workspaceId, message);
    } catch {
      // Store records the error.
    }
  }

  async function generateCommit() {
    setNotice(null);
    try {
      const result = await useGitStore.getState().generateCommit(client(), workspaceId);
      setMessage(result.message);
      setWarnings(result.warnings);
    } catch {
      // Store records the error.
    }
  }

  async function fixWithAi() {
    setNotice(null);
    try {
      const result = await useGitStore.getState().fixCommitFailure(client(), workspaceId);
      openSession(result.session_id);
    } catch (failure) {
      setNotice(errorMessage(failure));
    }
  }

  async function continueOperation() {
    setNotice(null);
    try {
      const result = await useGitStore.getState().continueOperation(client(), workspaceId);
      if (result.completed) setNotice(vi.review.actionDone);
    } catch {
      // Store records the error.
    }
  }

  async function resolveWithAi() {
    setNotice(null);
    try {
      const result = await useGitStore.getState().resolveConflicts(client(), workspaceId);
      openSession(result.session_id);
    } catch (failure) {
      setNotice(errorMessage(failure));
    }
  }

  async function pushNormal() {
    setNotice(null);
    setConfirmForce(false);
    try {
      const result = await useGitStore.getState().push(client(), workspaceId, "normal");
      if (result.rejected) setNotice(vi.git.pushRejected);
    } catch {
      // Store records the error.
    }
  }

  async function forcePushWithLease() {
    setNotice(null);
    try {
      await useGitStore.getState().push(client(), workspaceId, "force_with_lease", true);
      setConfirmForce(false);
    } catch {
      // Store records the error.
    }
  }

  async function generatePr() {
    setNotice(null);
    try {
      const result = await useGitStore.getState().generatePr(client(), workspaceId, {
        base: prBase.trim(),
        current_title: prTitle,
        current_body: prBody,
      });
      setPrTitle(result.title);
      setPrBody(result.body);
      setWarnings(result.warnings);
    } catch {
      // Store records the error.
    }
  }

  async function loadCi() {
    try {
      await useGitStore.getState().loadCi(client(), workspaceId);
    } catch (failure) {
      setNotice(errorMessage(failure));
    }
  }

  async function toggleRunLog(run: GitCiRun) {
    if (selectedRun === run.run_id) {
      setSelectedRun(null);
      return;
    }
    setSelectedRun(run.run_id);
    try {
      await useGitStore.getState().loadCiLog(client(), workspaceId, run.run_id);
    } catch (failure) {
      setNotice(errorMessage(failure));
    }
  }

  async function createCiTask(runId: string) {
    setCreatingTask(true);
    setNotice(null);
    try {
      const result = await useGitStore.getState().createCiFixTask(client(), workspaceId, runId);
      setNotice(vi.git.ciTaskCreated);
      openSession(result.session_id);
    } catch (failure) {
      setNotice(errorMessage(failure));
    } finally {
      setCreatingTask(false);
    }
  }

  if (status && !status.is_repo) {
    return (
      <section className="git-panel" data-testid="git-panel">
        <p className="empty-state">{vi.git.notRepo}</p>
        <button type="button" className="ghost small" data-testid="git-refresh" onClick={() => void refresh()}>
          {vi.git.refresh}
        </button>
      </section>
    );
  }

  const flags = gitPanelFlags({
    status,
    commitResult,
    pushResult,
    aiEnabled,
    modelAvailable: aiModelAvailable,
    orchestrationEnabled,
    prBase,
  });
  const showForceAction = pushRejected || confirmForce;

  return (
    <section className="git-panel" data-testid="git-panel" aria-label={vi.git.title}>
      <header className="git-panel-head">
        <div>
          <h2>{vi.git.title}</h2>
          {status ? (
            <p className="muted" data-testid="git-branch-line">
              {status.detached || !status.branch
                ? vi.git.detached
                : vi.git.branch(status.branch)}{" "}
              · {vi.git.aheadBehind(Number(status.ahead), Number(status.behind))}
            </p>
          ) : null}
        </div>
        <button
          type="button"
          className="ghost small"
          data-testid="git-refresh"
          disabled={busy}
          onClick={() => void refresh()}
        >
          {vi.git.refresh}
        </button>
      </header>

      {error ? <p className="error-text" data-testid="git-error">{error}</p> : null}
      {notice ? <p className="muted" data-testid="git-notice">{notice}</p> : null}

      {hasOperation && operation ? (
        <section className="git-section git-operation" data-testid="git-operation">
          <h3>{vi.git.operationTitle(vi.git.operationNames[operation] ?? operation)}</h3>
          {conflicts.length > 0 ? (
            <>
              <p>{vi.git.conflictsTitle}</p>
              <ul data-testid="git-conflict-list">
                {conflicts.map((conflict) => (
                  <li key={`${conflict.path}-${conflict.kind}`}>
                    <code>{conflict.path}</code> ({vi.git.conflictKinds[conflict.kind] ?? conflict.kind})
                  </li>
                ))}
              </ul>
            </>
          ) : null}
          <div className="git-actions">
            {flags.canShowResolve ? (
              <button
                type="button"
                className="small"
                data-testid="git-resolve-conflicts"
                disabled={busy}
                onClick={() => void resolveWithAi()}
              >
                {busy ? vi.git.resolving : vi.git.resolveWithAi}
              </button>
            ) : null}
            <button
              type="button"
              className="small"
              data-testid="git-continue"
              disabled={busy || flags.continueDisabled}
              title={conflicts.length > 0 ? vi.git.continueBlocked : undefined}
              onClick={() => void continueOperation()}
            >
              {vi.git.continueOperation}
            </button>
          </div>
        </section>
      ) : null}

      <section className="git-section git-changes">
        <div>
          <h3>{vi.git.stagedTitle} ({staged.length})</h3>
          {staged.length === 0 ? (
            <p className="muted">{vi.git.noChanges}</p>
          ) : (
            <ul data-testid="git-staged-list">
              {staged.map((entry) => (
                <li key={`staged-${entry.path}`}>
                  <code>{entry.status}</code> {entry.path}
                </li>
              ))}
            </ul>
          )}
        </div>
        <div>
          <h3>{vi.git.unstagedTitle} ({unstaged.length})</h3>
          {unstaged.length === 0 ? null : (
            <ul data-testid="git-unstaged-list">
              {unstaged.map((entry) => (
                <li key={`unstaged-${entry.path}`}>
                  <code>{entry.status}</code> {entry.path}
                </li>
              ))}
            </ul>
          )}
        </div>
        <div>
          <h3>{vi.git.untrackedTitle} ({untracked.length})</h3>
          {untracked.length === 0 ? null : (
            <ul data-testid="git-untracked-list">
              {untracked.map((path) => <li key={`untracked-${path}`}>{path}</li>)}
            </ul>
          )}
        </div>
      </section>

      <section className="git-section git-commit">
        <label>
          <span>{vi.git.commitLabel}</span>
          <textarea
            data-testid="git-commit-message"
            value={message}
            placeholder={vi.git.commitPlaceholder}
            rows={3}
            onChange={(event) => setMessage(event.target.value)}
          />
        </label>
        <div className="git-actions">
          {flags.canGenerateCommit ? (
            <button
              type="button"
              className="small"
              data-testid="git-generate-commit"
              disabled={busy || generating}
              onClick={() => void generateCommit()}
            >
              {generating ? vi.git.generating : vi.git.generateCommit}
            </button>
          ) : null}
          <button
            type="button"
            className="small"
            data-testid="git-commit"
            disabled={busy || message.trim().length === 0}
            onClick={() => void commit()}
          >
            {busy ? vi.git.committing : vi.git.commit}
          </button>
        </div>
        {warnings.length > 0 ? (
          <ul className="git-warnings" data-testid="git-warnings">
            {warnings.map((warning) => <li key={warning}>{warning}</li>)}
          </ul>
        ) : null}
        {commitResult && !commitResult.ok ? (
          <div className="git-hook-failure">
            <h3>{vi.git.hookOutputTitle}</h3>
            <pre data-testid="git-hook-output">{commitResult.output}</pre>
            {flags.canFixCommit ? (
              <button
                type="button"
                className="small"
                data-testid="git-fix-commit"
                disabled={busy}
                onClick={() => void fixWithAi()}
              >
                {busy ? vi.git.fixing : vi.git.fixWithAi}
              </button>
            ) : null}
          </div>
        ) : flags.canFixCommit ? (
          <button
            type="button"
            className="small"
            data-testid="git-fix-commit"
            disabled={busy}
            onClick={() => void fixWithAi()}
          >
            {busy ? vi.git.fixing : vi.git.fixWithAi}
          </button>
        ) : null}
      </section>

      <section className="git-section git-push">
        <div className="git-actions">
          <button
            type="button"
            className="small"
            data-testid="git-push"
            disabled={busy}
            onClick={() => void pushNormal()}
          >
            {busy ? vi.git.pushing : vi.git.push}
          </button>
          {showForceAction ? (
            <button
              type="button"
              className="small danger"
              data-testid="git-force-push"
              disabled={busy}
              onClick={() => setConfirmForce(true)}
            >
              {vi.git.forcePush}
            </button>
          ) : null}
        </div>
        {confirmForce ? (
          <div className="git-force-confirm panel" role="dialog" aria-modal="true" data-testid="git-force-confirm">
            <h3>{vi.git.forceConfirmTitle}</h3>
            <p>{vi.git.forceConfirmBody}</p>
            <div className="git-actions">
              <button
                type="button"
                className="small danger"
                data-testid="git-force-confirm-ok"
                disabled={busy}
                onClick={() => void forcePushWithLease()}
              >
                {vi.git.forceConfirmOk}
              </button>
              <button
                type="button"
                className="ghost small"
                data-testid="git-force-confirm-cancel"
                disabled={busy}
                onClick={() => setConfirmForce(false)}
              >
                {vi.git.cancel}
              </button>
            </div>
          </div>
        ) : null}
        {pushResult && !pushResult.ok && !pushResult.rejected ? (
          <pre data-testid="git-push-output">{pushResult.output}</pre>
        ) : null}
      </section>

      <section className="git-section git-pr">
        <h3>{vi.git.prTitleHeading}</h3>
        <label>
          <span>{vi.git.prBase}</span>
          <input
            data-testid="git-pr-base"
            value={prBase}
            onChange={(event) => setPrBase(event.target.value)}
          />
        </label>
        <label>
          <span>{vi.git.prTitle}</span>
          <input
            data-testid="git-pr-title"
            value={prTitle}
            onChange={(event) => setPrTitle(event.target.value)}
          />
        </label>
        <label>
          <span>{vi.git.prBody}</span>
          <textarea
            data-testid="git-pr-body"
            value={prBody}
            rows={4}
            onChange={(event) => setPrBody(event.target.value)}
          />
        </label>
        {flags.canGeneratePr ? (
          <button
            type="button"
            className="small"
            data-testid="git-generate-pr"
            disabled={generating}
            onClick={() => void generatePr()}
          >
            {generating ? vi.git.generating : vi.git.generatePr}
          </button>
        ) : (
          <p className="muted">{vi.git.prNeedsBranch}</p>
        )}
      </section>

      <section className="git-section git-ci" data-testid="git-ci">
        <div className="git-ci-head">
          <h3>{vi.git.ciTitle}</h3>
          <button
            type="button"
            className="ghost small"
            data-testid="git-ci-refresh"
            onClick={() => void loadCi()}
          >
            {vi.git.ciRefresh}
          </button>
        </div>
        {ci === undefined ? null : !ci.available ? (
          <p className="muted" data-testid="git-ci-unavailable">
            {vi.git.ciUnavailable} {ci.error ?? ""}
          </p>
        ) : ci.error ? (
          <p className="error-text">{ci.error}</p>
        ) : ci.runs.length === 0 ? (
          <p className="muted">{vi.git.ciNoRuns}</p>
        ) : (
          <ul data-testid="git-ci-runs">
            {ci.runs.map((run) => (
              <li key={run.run_id}>
                <div>
                  <strong>{run.workflow_name ?? `run ${run.run_id}`}</strong>{" "}
                  <span className="muted">{run.display_title ?? run.run_id}</span>{" "}
                  <span className="badge">{run.conclusion}</span>
                </div>
                <div className="git-actions">
                  <button
                    type="button"
                    className="ghost small"
                    data-testid="git-ci-log"
                    data-run-id={run.run_id}
                    onClick={() => void toggleRunLog(run)}
                  >
                    {selectedRun === run.run_id ? vi.git.ciHideLog : vi.git.ciShowLog}
                  </button>
                  {flags.canShowCiFix ? (
                    <button
                      type="button"
                      className="small"
                      data-testid="git-ci-fix"
                      data-run-id={run.run_id}
                      disabled={creatingTask}
                      onClick={() => void createCiTask(run.run_id)}
                    >
                      {creatingTask ? vi.git.ciCreating : vi.git.ciCreateTask}
                    </button>
                  ) : null}
                </div>
                {selectedRun === run.run_id && ciLog ? (
                  <pre data-testid="git-ci-log-output">{ciLog.output}</pre>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        {!orchestrationEnabled ? (
          <p className="muted">{vi.git.ciNeedsOrchestration}</p>
        ) : null}
      </section>
    </section>
  );
}

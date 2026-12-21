import { useRef, useState } from "react";
import type { OrchDispatch, OrchTask } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { ModalDialog } from "../extensions/ModalDialog";
import { managerTime } from "../manager/managerQuery";
import { cardStatusLabel, cardStatusTone, parseCardStatus } from "./cardStatus";
import { dispatchStateLabel, dispatchTone, workerStateLabel, workerTone } from "./labels";
import {
  loadWorkerTokens,
  workerActions,
  type TokenSummary,
} from "./orchestrationActions";

export function AbandonDialog({
  dispatchId,
  busy,
  onCancel,
  onConfirm,
}: {
  dispatchId: string;
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const safe = useRef<HTMLButtonElement>(null);
  return (
    <ModalDialog
      title={vi.orchestration.abandonTitle}
      busy={busy}
      onClose={onCancel}
      initialFocusRef={safe}
      className="ext-dialog manager-dialog"
    >
      <p>{vi.orchestration.abandonConfirm(dispatchId)}</p>
      <div className="ext-dialog-actions">
        <button type="button" ref={safe} disabled={busy} onClick={onCancel}>
          {vi.orchestration.cancel}
        </button>
        <button type="button" className="danger" disabled={busy} onClick={onConfirm}>
          {vi.orchestration.abandon}
        </button>
      </div>
    </ModalDialog>
  );
}

export interface WorkerCardProps {
  dispatch: OrchDispatch;
  task: OrchTask;
  /** True when this is the task's latest dispatch (retry requires it). */
  current: boolean;
  host: HostClient;
  busy: boolean;
  message?: { text: string; error: boolean };
  onAction: (action: "stop" | "abandon" | "retry", dispatchId: string) => void;
  onTranscript: (sessionId: string) => void;
  onChangeSet: (changesetId: string) => void;
}

export function WorkerCard({
  dispatch,
  task,
  current,
  host,
  busy,
  message,
  onAction,
  onTranscript,
  onChangeSet,
}: WorkerCardProps) {
  const strings = vi.orchestration;
  const worker = dispatch.worker;
  const card = parseCardStatus(task.note);
  const actions = workerActions(dispatch, task.state, current);
  const [confirmAbandon, setConfirmAbandon] = useState(false);
  const [tokens, setTokens] = useState<TokenSummary>();
  const [tokenError, setTokenError] = useState<string>();
  const [loadingTokens, setLoadingTokens] = useState(false);
  const model = worker.model_ref
    ? `${worker.model_ref.provider_id}/${worker.model_ref.model_id}`
    : strings.defaultModel;

  async function readTokens() {
    if (!worker.session_id || loadingTokens) return;
    setLoadingTokens(true);
    setTokenError(undefined);
    try {
      setTokens(await loadWorkerTokens(host, worker.session_id));
    } catch {
      setTokenError(strings.tokenFailed);
    } finally {
      setLoadingTokens(false);
    }
  }

  return (
    <article
      className="orch-worker"
      aria-label={`${dispatchStateLabel(dispatch.state)} · ${dispatch.id}`}
      data-dispatch-id={dispatch.id}
    >
      <header className="orch-worker-head">
        <code>{dispatch.id}</code>
        <span className={`orch-badge orch-badge-${dispatchTone(dispatch.state)}`}>
          {dispatchStateLabel(dispatch.state)}
        </span>
        <span className={`orch-badge orch-badge-${workerTone(worker.state)}`}>
          {workerStateLabel(worker.state)}
        </span>
      </header>
      <dl className="orch-worker-fields">
        <div>
          <dt>{strings.agent}</dt>
          <dd>{worker.agent}</dd>
        </div>
        <div>
          <dt>{strings.model}</dt>
          <dd>{model}</dd>
        </div>
        {worker.effort ? (
          <div>
            <dt>{strings.effort}</dt>
            <dd>{worker.effort}</dd>
          </div>
        ) : null}
        <div>
          <dt>{strings.isolation}</dt>
          <dd>
            {strings.isolations[worker.isolation]}
            {worker.worktree_id ? (
              <>
                {" · "}
                <code>{worker.worktree_id}</code>
              </>
            ) : null}
          </dd>
        </div>
        <div>
          <dt>{strings.depth(dispatch.depth)}</dt>
          <dd>{strings.attempt(task.attempt)}</dd>
        </div>
        {card.status ? (
          <div>
            <dt>{strings.cardStatusLabel}</dt>
            <dd>
              <span
                className={`orch-badge orch-badge-${cardStatusTone(card.status)} orch-card-status`}
              >
                {cardStatusLabel(card.status)}
              </span>
              {card.text ? <span className="muted"> · {card.text}</span> : null}
            </dd>
          </div>
        ) : null}
        {dispatch.retry_of ? (
          <div>
            <dt>{strings.retryOf(dispatch.retry_of)}</dt>
            <dd>{managerTime(dispatch.created_ms)}</dd>
          </div>
        ) : null}
        {dispatch.files_modified.length > 0 ? (
          <div>
            <dt>{strings.files(dispatch.files_modified.length)}</dt>
            <dd>{dispatch.files_modified.join(", ")}</dd>
          </div>
        ) : null}
        {dispatch.summary ? (
          <div>
            <dt>{strings.summary}</dt>
            <dd>{dispatch.summary}</dd>
          </div>
        ) : null}
        {worker.last_error ? (
          <div>
            <dt>{strings.error}</dt>
            <dd className="error-text">{worker.last_error}</dd>
          </div>
        ) : null}
      </dl>
      <div className="manager-actions orch-worker-actions">
        {actions.stop ? (
          <button
            type="button"
            className="small"
            disabled={busy}
            aria-label={strings.actionLabel(strings.stop, dispatch.id)}
            onClick={() => onAction("stop", dispatch.id)}
          >
            {strings.stop}
          </button>
        ) : null}
        {worker.state === "stopping" ? (
          <span role="status" className="muted">
            {strings.stopping}
          </span>
        ) : null}
        {actions.abandon ? (
          <button
            type="button"
            className="small danger"
            disabled={busy}
            aria-label={strings.actionLabel(strings.abandon, dispatch.id)}
            onClick={() => setConfirmAbandon(true)}
          >
            {strings.abandon}
          </button>
        ) : null}
        {actions.retry ? (
          <button
            type="button"
            className="small primary"
            disabled={busy}
            aria-label={strings.actionLabel(strings.retry, dispatch.id)}
            onClick={() => onAction("retry", dispatch.id)}
          >
            {strings.retry}
          </button>
        ) : null}
        {worker.session_id ? (
          <button
            type="button"
            className="small"
            aria-label={strings.actionLabel(strings.transcript, dispatch.id)}
            onClick={() => onTranscript(worker.session_id!)}
          >
            {strings.transcript}
          </button>
        ) : null}
        {dispatch.changeset_id ? (
          <button
            type="button"
            className="small"
            aria-label={strings.actionLabel(strings.changeset, dispatch.id)}
            onClick={() => onChangeSet(dispatch.changeset_id!)}
          >
            {strings.changeset}
          </button>
        ) : null}
        {worker.session_id ? (
          <button
            type="button"
            className="small"
            disabled={loadingTokens}
            aria-label={strings.actionLabel(strings.tokens, dispatch.id)}
            onClick={() => void readTokens()}
          >
            {strings.tokens}
          </button>
        ) : null}
      </div>
      {tokens ? (
        <p className="muted" role="status">
          {strings.tokenSummary(tokens.input, tokens.output, tokens.calls)}
        </p>
      ) : null}
      {tokenError ? (
        <p className="error-text" role="alert">
          {tokenError}
        </p>
      ) : null}
      {message ? (
        <p className={message.error ? "error-text" : undefined} role={message.error ? "alert" : "status"}>
          {message.text}
        </p>
      ) : null}
      {confirmAbandon ? (
        <AbandonDialog
          dispatchId={dispatch.id}
          busy={busy}
          onCancel={() => setConfirmAbandon(false)}
          onConfirm={() => {
            setConfirmAbandon(false);
            onAction("abandon", dispatch.id);
          }}
        />
      ) : null}
    </article>
  );
}

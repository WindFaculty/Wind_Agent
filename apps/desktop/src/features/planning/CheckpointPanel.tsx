import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import type { CheckpointDiffFile, CheckpointSummary, RewindScope } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { activeHost } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { reviewTurnTitle } from "../review/reviewGroups";
import { RadioGroup, activateOnEnter } from "./RadioGroup";
import { confirmCheckpointRestore } from "./checkpointActions";
import { planningError } from "./planningActions";

const strings = vi.checkpoints;

function useCheckpointDiff(workspaceId: string, checkpointId: string, revision: number, against?: string, host?: HostClient) {
  const [files, setFiles] = useState<CheckpointDiffFile[]>();
  const [error, setError] = useState(false);
  useEffect(() => {
    let active = true;
    setFiles(undefined);
    setError(false);
    async function load() {
      try {
        const result = await (host ?? activeHost()).call("checkpoint/diff", {
          workspace_id: workspaceId, checkpoint_id: checkpointId, ...(against ? { against } : {}),
        });
        if (active) setFiles(result.files);
      } catch {
        if (active) setError(true);
      }
    }
    void load();
    return () => { active = false; };
  }, [workspaceId, checkpointId, revision, against, host]);
  return { files, error };
}

function CheckpointDiff({ workspaceId, checkpoint, revision, host }: {
  workspaceId: string;
  checkpoint: CheckpointSummary;
  revision: number;
  host?: HostClient;
}) {
  const { files, error } = useCheckpointDiff(workspaceId, checkpoint.checkpoint_id, revision, undefined, host);
  return (
    <div>
      <p className="muted">{checkpoint.kind === "turn_end" ? strings.againstStart : strings.againstWorktree}</p>
      {error ? <p className="error-text" role="alert">{strings.diffFailed}</p> : null}
      {!files && !error ? <p role="status">{strings.diffLoading}</p> : null}
      {files?.length === 0 ? <p className="muted">{strings.noDiff}</p> : null}
      <ul className="planning-list">
        {files?.map((file) => (
          <li key={file.path} className="checkpoint-file">
            <span>{strings.fileStatus[file.status]}</span>
            <span className="file-path">{file.path}</span>
            <span className="muted">+{file.added} / −{file.removed}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function RestoreFileChoices({ files, excluded, onToggle }: {
  files: CheckpointDiffFile[];
  excluded: ReadonlySet<string>;
  onToggle: (path: string, checked: boolean) => void;
}) {
  return (
    <ul className="planning-list" aria-label={strings.chooseFiles}>
      {files.map((file) => (
        <li key={file.path}>
          <label className="checkpoint-file">
            <input type="checkbox" aria-label={strings.chooseFile(file.path)}
              checked={!excluded.has(file.path)} onKeyDown={activateOnEnter}
              onChange={(event) => onToggle(file.path, event.currentTarget.checked)} />
            <span>{file.status === "deleted" ? strings.fileWillDelete : strings.fileWillChange}</span>
            <span className="file-path">{file.path}</span>
          </label>
        </li>
      ))}
    </ul>
  );
}

export function RestoreDialog({
  workspaceId, sessionId, checkpoint, close, onRestored, running, revision, host,
}: {
  workspaceId: string;
  sessionId: string;
  checkpoint: CheckpointSummary;
  close: () => void;
  onRestored: () => void;
  running: boolean;
  revision: number;
  host?: HostClient;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const headingId = useId();
  const pending = useRef(false);
  const [scope, setScope] = useState<RewindScope>("files");
  const [excluded, setExcluded] = useState<ReadonlySet<string>>(() => new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const { files, error: diffError } = useCheckpointDiff(workspaceId, checkpoint.checkpoint_id, revision, "working_tree", host);
  const selected = files?.filter((file) => !excluded.has(file.path)).map((file) => file.path) ?? [];
  const disabled = busy || running || (scope !== "conversation" && (
    !files || (scope === "files" && files.length > 0 && selected.length === 0)
  ));

  useEffect(() => {
    const element = dialog.current;
    if (!element) return;
    const opener = document.activeElement;
    element.showModal();
    confirm.current?.focus();
    return () => {
      element.close();
      if (opener instanceof HTMLElement) opener.focus();
    };
  }, []);

  function toggle(path: string, checked: boolean) {
    setExcluded((previous) => {
      const next = new Set(previous);
      if (checked) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled || pending.current) return;
    setBusy(true);
    setError(undefined);
    try {
      const result = await confirmCheckpointRestore(
        host ?? activeHost(), pending, workspaceId, sessionId, checkpoint.checkpoint_id, scope, selected,
      );
      if (!result) return;
      if (scope === "files") {
        useSessionStore.getState().recordFileRestore(sessionId, checkpoint.checkpoint_id, result.rescue_checkpoint_id);
      }
      onRestored();
      close();
    } catch (cause) {
      setError(planningError(cause, strings.restoreFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <dialog
      className="checkpoint-dialog"
      ref={dialog}
      aria-labelledby={headingId}
      onCancel={(event) => {
        event.preventDefault();
        if (!pending.current) close();
      }}
    >
      <h3 id={headingId}>{strings.confirmTitle}</h3>
      <p>{checkpoint.checkpoint_id}</p>
      <form onSubmit={(event) => void submit(event)}>
        <RadioGroup label={strings.scopeLabel} options={strings.scope}
          disabled={busy} value={scope} onChange={setScope} />
        {scope !== "files" ? <p>{strings.conversationWarning}</p> : null}
        {scope !== "conversation" ? (
          <>
            <p>{strings.rescueWarning}</p>
            <p>{strings.ignored(checkpoint.ignored_skipped)}</p>
            <p>{strings.outsideWarning}</p>
            {diffError ? <p className="error-text" role="alert">{strings.diffFailed}</p> : null}
            {!files && !diffError ? <p role="status">{strings.diffLoading}</p> : null}
            {files?.length === 0 ? <p>{strings.noDiff}</p> : null}
            {files && scope === "files" ? (
              <RestoreFileChoices files={files} excluded={excluded} onToggle={toggle} />
            ) : null}
          </>
        ) : null}
        {error ? <p className="error-text" role="alert">{error}</p> : null}
        <div className="planning-actions">
          <button type="button" onClick={close} disabled={busy}>{strings.cancel}</button>
          <button type="submit" className="danger" ref={confirm} aria-disabled={disabled}>
            {busy ? strings.restoring : strings.confirm}
          </button>
        </div>
      </form>
    </dialog>
  );
}

export function CheckpointEntry({
  checkpoint, workspaceId, revision, turnTitle, running, onRestore, host,
}: {
  checkpoint: CheckpointSummary;
  workspaceId: string;
  revision: number;
  turnTitle: string;
  running: boolean;
  onRestore: () => void;
  host?: HostClient;
}) {
  const [open, setOpen] = useState(false);
  const diffId = useId();
  const date = new Date(checkpoint.created_ms);
  return (
    <li className="planning-card">
      <strong>{strings.kind[checkpoint.kind]}</strong>
      <span>{turnTitle}</span>
      <div className="muted">
        <time dateTime={date.toISOString()}>{date.toLocaleString("vi-VN")}</time>
        {" · "}{vi.info.files(checkpoint.files_changed)}
      </div>
      <div className="planning-actions">
        <button type="button" className="small" aria-label={strings.diffLabel(checkpoint.checkpoint_id)}
          aria-expanded={open} aria-controls={diffId} onClick={() => setOpen(!open)}>
          {strings.diff}
        </button>
        <button type="button" className="small" disabled={running}
          aria-label={strings.restoreLabel(checkpoint.checkpoint_id)} onClick={onRestore}>
          {strings.restore}
        </button>
      </div>
      <div id={diffId} hidden={!open}>
        {open ? <CheckpointDiff workspaceId={workspaceId} checkpoint={checkpoint} revision={revision} host={host} /> : null}
      </div>
    </li>
  );
}

export function CheckpointPanel({ workspaceId, sessionId, checkpointId, runActive, host }: {
  workspaceId: string; sessionId: string; checkpointId?: string; runActive?: boolean; host?: HostClient;
}) {
  const session = useSessionStore((state) => state.sessions[sessionId]);
  const revision = session?.checkpointSeq ?? 0;
  const running = runActive || session?.currentTurnId !== undefined;
  const [checkpoints, setCheckpoints] = useState<CheckpointSummary[]>();
  const [error, setError] = useState(false);
  const [target, setTarget] = useState<CheckpointSummary>();
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    let current = true;
    async function load() {
      try {
        const result = await (host ?? activeHost()).call("checkpoint/list", { workspace_id: workspaceId });
        if (current) {
          setCheckpoints(result.checkpoints.filter((checkpoint) => checkpoint.session_id === sessionId &&
            (!checkpointId || checkpoint.checkpoint_id === checkpointId)));
          setError(false);
        }
      } catch {
        if (current) setError(true);
      }
    }
    void load();
    return () => { current = false; };
  }, [workspaceId, sessionId, revision, refresh, checkpointId, host]);

  return (
    <section aria-label={strings.timeline} className="planning-panel">
      {!checkpoints && !error ? <p role="status">{strings.loading}</p> : null}
      {error ? <p className="error-text" role="alert">{strings.listFailed}</p> : null}
      {checkpoints?.length === 0 ? <p className="muted">{checkpointId ? vi.manager.checkpointMissing : strings.empty}</p> : null}
      <ol className="planning-list">
        {checkpoints?.map((checkpoint) => (
          <CheckpointEntry
            key={checkpoint.checkpoint_id}
            checkpoint={checkpoint}
            workspaceId={workspaceId}
            revision={revision}
            turnTitle={reviewTurnTitle(session, checkpoint.turn_id)}
            running={running}
            onRestore={() => setTarget(checkpoint)}
            host={host}
          />
        ))}
      </ol>
      {target ? (
        <RestoreDialog
          workspaceId={workspaceId}
          sessionId={sessionId}
          checkpoint={target}
          close={() => setTarget(undefined)}
          onRestored={() => setRefresh((value) => value + 1)}
          running={running}
          revision={revision}
          host={host}
        />
      ) : null}
    </section>
  );
}

import { Info, ShieldCheck, ShieldOff } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { WriteGrant } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { ModalDialog } from "./ModalDialog";
import {
  fetchWorkspaceWriteGrant,
  grantWorkspaceWrite,
  revokeWorkspaceWrite,
  writeGrantErrorMessage,
} from "./workspaceWriteActions";

function WriteGrantBadge({ grant }: { grant: WriteGrant }) {
  const label = vi.workspaceWrite.states[grant];
  if (grant === "granted") {
    return (
      <span className="ext-chip is-ok" data-testid="write-grant-status" data-grant={grant}>
        <ShieldCheck size={12} aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }
  if (grant === "revoked") {
    return (
      <span className="ext-chip is-warn" data-testid="write-grant-status" data-grant={grant}>
        <ShieldOff size={12} aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }
  return (
    <span className="ext-chip" data-testid="write-grant-status" data-grant={grant}>
      <Info size={12} aria-hidden="true" />
      <span>{label}</span>
    </span>
  );
}

export function RevokeWriteDialog({
  workspaceId,
  onClose,
  onRevoked,
}: {
  workspaceId: string;
  onClose: () => void;
  onRevoked: (activeRuns: number) => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    if (busy || pending.current) return;
    setBusy(true);
    setError(null);
    try {
      const result = await revokeWorkspaceWrite(activeHost(), workspaceId, pending);
      if (!result) return;
      useWorkspaceStore.getState().setWriteGrant(workspaceId, "revoked");
      onRevoked(Number(result.active_runs));
      onClose();
    } catch (caught) {
      setError(writeGrantErrorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      title={vi.workspaceWrite.revokeTitle}
      busy={busy}
      onClose={onClose}
      initialFocusRef={confirmRef}
      testId="revoke-write-dialog"
    >
      <p>{vi.workspaceWrite.revokeBody}</p>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <div className="ext-dialog-actions">
        <button type="button" className="ghost" onClick={onClose} disabled={busy}>
          {vi.models.cancel}
        </button>
        <button
          type="button"
          className="danger"
          ref={confirmRef}
          data-testid="confirm-revoke-write"
          onClick={() => void confirm()}
          disabled={busy}
        >
          {vi.workspaceWrite.confirmRevoke}
        </button>
      </div>
    </ModalDialog>
  );
}

export function GrantWriteDialog({
  workspaceId,
  onClose,
  onGranted,
}: {
  workspaceId: string;
  onClose: () => void;
  onGranted: () => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await grantWorkspaceWrite(activeHost(), workspaceId);
      useWorkspaceStore.getState().setWriteGrant(workspaceId, "granted");
      onGranted();
      onClose();
    } catch (caught) {
      setError(writeGrantErrorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      title={vi.workspaceWrite.grantTitle}
      busy={busy}
      onClose={onClose}
      initialFocusRef={confirmRef}
      testId="grant-write-dialog"
    >
      <p>{vi.workspaceWrite.grantBody}</p>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <div className="ext-dialog-actions">
        <button type="button" className="ghost" onClick={onClose} disabled={busy}>
          {vi.models.cancel}
        </button>
        <button
          type="button"
          className="primary"
          ref={confirmRef}
          data-testid="confirm-grant-write"
          onClick={() => void confirm()}
          disabled={busy}
        >
          {vi.workspaceWrite.confirmGrant}
        </button>
      </div>
    </ModalDialog>
  );
}

export function WorkspaceWriteControls({
  workspaceId,
  grant,
  activeRuns,
  onOpenRevoke,
  onOpenGrant,
}: {
  workspaceId: string;
  grant?: WriteGrant;
  activeRuns?: number;
  onOpenRevoke: () => void;
  onOpenGrant: () => void;
}) {
  return (
    <section className="panel" aria-label={vi.workspaceWrite.title} data-testid="workspace-write-panel" data-workspace-id={workspaceId}>
      <h2>{vi.workspaceWrite.title}</h2>
      <div className="ext-card-head">
        <span className="muted">{vi.workspaceWrite.statusLabel}:</span>
        {grant ? (
          <WriteGrantBadge grant={grant} />
        ) : (
          <span className="muted">{vi.workspaceWrite.unknownStatus}</span>
        )}
      </div>
      {activeRuns !== undefined && activeRuns > 0 ? (
        <p className="muted" role="status" data-testid="write-active-runs">
          {vi.workspaceWrite.activeRunsNotice(activeRuns)}
        </p>
      ) : null}
      {grant === "granted" ? (
        <div className="ext-dialog-actions">
          <button
            type="button"
            className="ghost small danger"
            data-testid="revoke-write-button"
            onClick={onOpenRevoke}
          >
            {vi.workspaceWrite.revokeButton}
          </button>
        </div>
      ) : null}
      {grant === "revoked" ? (
        <div className="ext-dialog-actions">
          <button
            type="button"
            className="primary small"
            data-testid="grant-write-button"
            onClick={onOpenGrant}
          >
            {vi.workspaceWrite.grantButton}
          </button>
        </div>
      ) : null}
    </section>
  );
}

export function WorkspaceWritePanel({ workspaceId }: { workspaceId: string }) {
  const grant = useWorkspaceStore(
    (state) =>
      state.workspaces[workspaceId]?.writeGrant ??
      state.recent.find((entry) => entry.workspace_id === workspaceId)?.write_grant,
  );
  const [confirmKind, setConfirmKind] = useState<"revoke" | "grant" | null>(null);
  const [activeRuns, setActiveRuns] = useState<number>(0);

  // The centre may reuse this component across a workspace switch: never let
  // an open dialog or the previous workspace's run count target the new one.
  useEffect(() => {
    setConfirmKind(null);
    setActiveRuns(0);
  }, [workspaceId]);

  useEffect(() => {
    if (grant !== undefined) return;
    let live = true;
    try {
      void fetchWorkspaceWriteGrant(activeHost(), workspaceId)
        .then((next) => {
          if (live && next) useWorkspaceStore.getState().setWriteGrant(workspaceId, next);
        })
        .catch(() => {});
    } catch {
      // Host not connected yet.
    }
    return () => {
      live = false;
    };
  }, [workspaceId, grant]);

  return (
    <>
      <WorkspaceWriteControls
        workspaceId={workspaceId}
        grant={grant}
        activeRuns={activeRuns}
        onOpenRevoke={() => setConfirmKind("revoke")}
        onOpenGrant={() => setConfirmKind("grant")}
      />
      {confirmKind === "revoke" ? (
        <RevokeWriteDialog
          workspaceId={workspaceId}
          onClose={() => setConfirmKind(null)}
          onRevoked={(count) => setActiveRuns(count)}
        />
      ) : null}
      {confirmKind === "grant" ? (
        <GrantWriteDialog
          workspaceId={workspaceId}
          onClose={() => setConfirmKind(null)}
          onGranted={() => setActiveRuns(0)}
        />
      ) : null}
    </>
  );
}

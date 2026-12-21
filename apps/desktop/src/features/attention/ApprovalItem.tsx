import { useRef, useState } from "react";
import type { OrchApprovalDecision } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { ApprovalSubmit } from "./attentionActions";
import type { ApprovalAttentionItem } from "./attentionModel";

export function ApprovalItem({
  item,
  coordinatorEnabled,
  onDecide,
}: {
  item: ApprovalAttentionItem;
  coordinatorEnabled: boolean;
  onDecide: ApprovalSubmit;
}) {
  const strings = vi.attention;
  const categoryLabel =
    vi.permissions.categories[item.category as keyof typeof vi.permissions.categories] ??
    item.category;
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [status, setStatus] = useState<string>();
  const requestRef = useRef<string | undefined>(undefined);

  async function decide(decision: OrchApprovalDecision) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    setStatus(undefined);
    const trimmed = reason.trim();
    const body =
      trimmed ||
      (decision === "allow"
        ? strings.approval.defaultAllowReason
        : strings.approval.defaultDenyReason);
    const requestId = requestRef.current ?? (requestRef.current = crypto.randomUUID());
    const outcome = await onDecide(item, decision, body, requestId);
    if (outcome.error) {
      setError(outcome.error);
      if (!outcome.network) requestRef.current = undefined;
    } else {
      requestRef.current = undefined;
      setReason("");
      setStatus(decision === "allow" ? strings.approval.sentAllow : strings.approval.sentDeny);
    }
    setBusy(false);
  }

  const agent = item.workerAgent;
  const reasonId = `approval-reason-${item.message.id}`;
  return (
    <article
      className="attention-item"
      data-attention-kind="approval"
      data-attention-key={item.key}
      aria-label={strings.approvalLabel(categoryLabel, item.runObjective)}
    >
      <header className="attention-item-head">
        <span className="orch-badge orch-badge-warn">{strings.groups.approval}</span>
        {item.humanOnly ? (
          <span className="orch-badge orch-badge-danger">{strings.approval.humanOnlyBadge}</span>
        ) : null}
        <span className="muted">{item.runObjective}</span>
        {item.taskTitle ? <span className="muted">· {item.taskTitle}</span> : null}
        {agent ? <span className="muted">· {strings.worker(agent)}</span> : null}
      </header>
      <p className="attention-question">
        <strong>{categoryLabel}</strong>
      </p>
      {item.action ? <p className="attention-body">{strings.approval.action(item.action)}</p> : null}
      <p className="attention-body">{item.entry.reason}</p>
      {item.entry.details ? <p className="attention-body muted">{item.entry.details}</p> : null}
      <p className="muted attention-hint">
        {item.humanOnly
          ? strings.approval.scopeHumanOnly(item.scopeReason)
          : strings.approval.scopeCoordinator}
      </p>
      <p className="muted attention-hint">{strings.approval.hint}</p>
      {!coordinatorEnabled ? (
        <p className="muted attention-hint">{strings.approval.coordinatorDisabled}</p>
      ) : null}
      <label className="visually-hidden" htmlFor={reasonId}>
        {strings.approval.reasonLabel}
      </label>
      <input
        id={reasonId}
        className="attention-reason"
        value={reason}
        disabled={busy}
        aria-label={strings.approval.reasonLabel}
        placeholder={strings.approval.reasonLabel}
        onChange={(event) => setReason(event.target.value)}
      />
      <div className="attention-options">
        <button
          type="button"
          className="small primary"
          disabled={busy}
          aria-label={strings.approval.actionLabel(
            strings.approval.allow,
            categoryLabel,
            item.runObjective,
          )}
          onClick={() => void decide("allow")}
        >
          {strings.approval.allow}
        </button>
        <button
          type="button"
          className="small"
          disabled={busy}
          aria-label={strings.approval.actionLabel(
            strings.approval.deny,
            categoryLabel,
            item.runObjective,
          )}
          onClick={() => void decide("deny")}
        >
          {strings.approval.deny}
        </button>
      </div>
      {error ? (
        <p role="alert" className="error-text">
          {error}
        </p>
      ) : null}
      {status ? <p role="status">{status}</p> : null}
    </article>
  );
}

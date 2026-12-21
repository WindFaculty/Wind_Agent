import { useState } from "react";
import type { RunApprovalDecision } from "../../generated/protocol";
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
  const categoryLabel = vi.permissions.categories[item.entry.category] ?? item.entry.category;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [status, setStatus] = useState<string>();

  async function decide(decision: RunApprovalDecision) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    setStatus(undefined);
    const outcome = await onDecide(item, decision);
    if (outcome.error) {
      setError(outcome.error);
    } else {
      setStatus(decision === "allow" ? strings.approval.sentAllow : strings.approval.sentDeny);
    }
    setBusy(false);
  }

  const agent = item.workerAgent;
  return (
    <article
      className="attention-item"
      data-attention-kind="approval"
      data-attention-key={item.key}
      aria-label={strings.approvalLabel(categoryLabel, item.runObjective)}
    >
      <header className="attention-item-head">
        <span className="orch-badge orch-badge-warn">{strings.groups.approval}</span>
        <span className="muted">{item.runObjective}</span>
        {item.taskTitle ? <span className="muted">· {item.taskTitle}</span> : null}
        {agent ? <span className="muted">· {strings.worker(agent)}</span> : null}
      </header>
      <p className="attention-question">
        <strong>{categoryLabel}</strong>
      </p>
      <p className="attention-body">{item.entry.reason}</p>
      {item.entry.details ? <p className="attention-body muted">{item.entry.details}</p> : null}
      <p className="muted attention-hint">{strings.approval.hint}</p>
      {!coordinatorEnabled ? (
        <p className="muted attention-hint">{strings.approval.coordinatorDisabled}</p>
      ) : null}
      <div className="attention-options">
        <button
          type="button"
          className="small primary"
          disabled={busy}
          aria-label={strings.approval.actionLabel(strings.approval.allow, categoryLabel, item.runObjective)}
          onClick={() => void decide("allow")}
        >
          {strings.approval.allow}
        </button>
        <button
          type="button"
          className="small"
          disabled={busy}
          aria-label={strings.approval.actionLabel(strings.approval.deny, categoryLabel, item.runObjective)}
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

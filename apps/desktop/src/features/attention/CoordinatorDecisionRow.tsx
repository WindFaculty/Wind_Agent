import { vi } from "../../i18n/vi";
import { managerTime } from "../manager/managerQuery";
import type { CoordinatorDecision } from "./attentionModel";

export function CoordinatorDecisionRow({
  decision,
  onOpenRun,
}: {
  decision: CoordinatorDecision;
  onOpenRun: (runId: string) => void;
}) {
  const strings = vi.attention;
  const categoryLabel = decision.category
    ? (vi.permissions.categories[decision.category as keyof typeof vi.permissions.categories] ??
      decision.category)
    : undefined;
  const outcomeLabel =
    decision.decision === "allow" ? strings.decision.approved : strings.decision.denied;
  return (
    <li className="attention-decision" data-attention-decision={decision.key}>
      <div className="attention-item-head">
        <span
          className={`orch-badge ${decision.decision === "allow" ? "orch-badge-success" : "orch-badge-danger"}`}
        >
          {outcomeLabel}
        </span>
        {categoryLabel ? <strong>{categoryLabel}</strong> : null}
        {decision.action ? <span className="muted">{decision.action}</span> : null}
        <span className="muted">· {decision.runObjective}</span>
        {decision.taskTitle ? <span className="muted">· {decision.taskTitle}</span> : null}
      </div>
      <p className="attention-body">{decision.answer.body}</p>
      <p className="muted">
        <time dateTime={new Date(decision.decidedAt).toISOString()}>
          {strings.decision.decidedAt(managerTime(decision.decidedAt))}
        </time>{" "}
        <button
          type="button"
          className="small"
          aria-label={strings.openRunLabel(decision.runObjective)}
          onClick={() => onOpenRun(decision.runId)}
        >
          {strings.openRun}
        </button>
      </p>
    </li>
  );
}

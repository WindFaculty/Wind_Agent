import { vi } from "../../i18n/vi";
import { managerTime } from "../manager/managerQuery";
import type { CoordinatorDecision } from "../attention/attentionModel";

/** Coordinator approval decisions shown in the Run dialog timeline. */
export function RunTimeline({ decisions }: { decisions: CoordinatorDecision[] }) {
  if (decisions.length === 0) return null;
  const strings = vi.attention;
  const orchestration = vi.orchestration;
  return (
    <section
      className="orch-timeline"
      data-testid="orch-run-timeline"
      aria-label={orchestration.timeline}
    >
      <h4>{orchestration.timeline}</h4>
      <ul className="attention-decisions">
        {decisions.map((decision) => {
          const categoryLabel = decision.category
            ? (vi.permissions.categories[
                decision.category as keyof typeof vi.permissions.categories
              ] ?? decision.category)
            : undefined;
          const action =
            decision.decision === "allow"
              ? strings.decision.approvedAction
              : strings.decision.deniedAction;
          const label = strings.decisionLabel(
            action,
            categoryLabel ?? strings.unknownCategory,
          );
          return (
            <li
              key={decision.key}
              className="attention-decision"
              data-timeline-decision={decision.key}
            >
              <div className="attention-item-head">
                <span
                  className={`orch-badge ${
                    decision.decision === "allow"
                      ? "orch-badge-success"
                      : "orch-badge-danger"
                  }`}
                >
                  {label}
                </span>
                {decision.action ? (
                  <span className="muted">{decision.action}</span>
                ) : null}
                {decision.taskTitle ? (
                  <span className="muted">· {decision.taskTitle}</span>
                ) : null}
                <time
                  className="muted"
                  dateTime={new Date(decision.decidedAt).toISOString()}
                >
                  · {managerTime(decision.decidedAt)}
                </time>
              </div>
              <p className="attention-body">{decision.answer.body}</p>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

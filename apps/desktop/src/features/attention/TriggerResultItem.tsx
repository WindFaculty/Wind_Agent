import { Check, Eye, X, XCircle } from "lucide-react";
import { vi } from "../../i18n/vi";
import type { TriggerResultAttentionItem } from "./attentionModel";

export function TriggerResultItem({
  item,
  onOpenRun,
  onDismiss,
}: {
  item: TriggerResultAttentionItem;
  onOpenRun?: (runId: string) => void;
  onDismiss?: (item: TriggerResultAttentionItem) => void;
}) {
  const strings = vi.attention;
  const labels = strings.triggerResult;
  const succeeded = item.outcome === "succeeded";
  const eventLabel =
    (labels.eventTypes as Record<string, string>)[item.eventType] ?? item.eventType;
  const eventParts = [
    labels.repo(item.repo || labels.none),
    ...(item.prNumber === undefined ? [] : [labels.pr(item.prNumber)]),
    ...(item.checkId === undefined ? [] : [labels.check(item.checkId)]),
  ];
  return (
    <li
      className="attention-item attention-trigger-result"
      data-testid={`attention-trigger-result-${item.runId}`}
      data-attention-kind="trigger_result"
      data-run-id={item.runId}
    >
      <div className="attention-suggestion-head">
        <span className="ext-chip">{labels.badge}</span>
        <span className={`ext-chip${succeeded ? " is-ok" : " is-danger"}`}>
          {succeeded ? <Check size={12} aria-hidden="true" /> : <XCircle size={12} aria-hidden="true" />}
          <span>{labels.outcome[item.outcome]}</span>
        </span>
      </div>
      <strong>{labels.trigger(item.triggerName, item.triggerId)}</strong>
      <p className="muted">
        {labels.eventType(eventLabel)} · {eventParts.join(" · ")}
      </p>
      <p className="muted">{labels.eventTitle(item.eventTitle)}</p>
      <p>{labels.summary(item.summary)}</p>
      <p className="muted">
        <code>{labels.changeset(item.changesetId ?? labels.none)}</code>
        {" · "}
        <code>{labels.worktree(item.worktreeId ?? labels.none)}</code>
      </p>
      <div className="attention-item-actions">
        {onOpenRun ? (
          <button
            type="button"
            className="ghost small"
            aria-label={labels.viewRunLabel(item.triggerName)}
            onClick={() => onOpenRun(item.runId)}
          >
            <Eye size={12} aria-hidden="true" />
            <span>{labels.viewRun}</span>
          </button>
        ) : null}
        {onDismiss ? (
          <button
            type="button"
            className="ghost small"
            aria-label={labels.dismissLabel(item.triggerName)}
            onClick={() => onDismiss(item)}
          >
            <X size={12} aria-hidden="true" />
            <span>{labels.dismiss}</span>
          </button>
        ) : null}
      </div>
    </li>
  );
}

import { Lightbulb, X } from "lucide-react";
import { vi } from "../../i18n/vi";
import type { SuggestionAttentionItem } from "./attentionModel";

export function SuggestionItem({
  item,
  onDismiss,
  onOpenRun,
}: {
  item: SuggestionAttentionItem;
  onDismiss?: (item: SuggestionAttentionItem) => void;
  onOpenRun?: (runId: string) => void;
}) {
  const strings = vi.attention;
  const canOpenRun = item.refKind === "run" && item.refId && onOpenRun;
  return (
    <li
      className="attention-item attention-suggestion"
      data-testid="attention-suggestion"
      data-attention-kind="suggestion"
      data-suggestion-id={item.key}
    >
      <div className="attention-suggestion-head">
        <span className="ext-chip">
          <Lightbulb size={12} aria-hidden="true" />
          <span>{strings.suggestion.badge}</span>
        </span>
        {item.refKind && item.refKind !== "run" && item.refId ? (
          <span className="muted small">
            {strings.suggestion.ref(item.refKind, item.refId)}
          </span>
        ) : null}
      </div>
      <strong>{item.title}</strong>
      <p className="attention-suggestion-detail">{item.detail}</p>
      {item.url ? (
        <a className="small" href={item.url} target="_blank" rel="noreferrer noopener">
          {strings.suggestion.openLink}
        </a>
      ) : null}
      <div className="attention-item-actions">
        {canOpenRun ? (
          <button
            type="button"
            className="ghost small"
            onClick={() => onOpenRun(item.refId!)}
          >
            {strings.openRun}
          </button>
        ) : null}
        {onDismiss ? (
          <button
            type="button"
            className="ghost small"
            aria-label={strings.suggestion.dismissLabel(item.title)}
            onClick={() => onDismiss(item)}
          >
            <X size={12} aria-hidden="true" />
            <span>{strings.suggestion.dismiss}</span>
          </button>
        ) : null}
      </div>
    </li>
  );
}

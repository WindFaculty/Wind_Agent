import { vi } from "../../i18n/vi";
import type { StuckAttentionItem } from "./attentionModel";

export function StuckItem({
  item,
  onOpenRun,
}: {
  item: StuckAttentionItem;
  onOpenRun: (runId: string) => void;
}) {
  const strings = vi.attention;
  return (
    <article
      className="attention-item"
      data-attention-kind="stuck"
      data-attention-key={item.key}
      aria-label={strings.stuckLabel(item.runObjective)}
    >
      <header className="attention-item-head">
        <span className="orch-badge orch-badge-danger">{strings.groups.stuck}</span>
        <span className="muted">{item.runObjective}</span>
      </header>
      <p className="attention-body">{item.message.body}</p>
      <div className="attention-options">
        <button
          type="button"
          className="small"
          aria-label={strings.openRunLabel(item.runObjective)}
          onClick={() => onOpenRun(item.runId)}
        >
          {strings.stuck.openRun}
        </button>
      </div>
    </article>
  );
}

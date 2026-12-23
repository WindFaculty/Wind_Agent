import { vi } from "../../i18n/vi";
import type { Slot } from "../../state/codegraphStore";

export function SlotError({ slot, onRetry }: { slot: Slot<unknown>; onRetry(): void }) {
  if (!slot.error) return null;
  // The host names a target it no longer has; retrying the same one cannot work.
  const gone = /^unknown target `([^`]+)`/.exec(slot.error)?.[1];
  if (gone !== undefined) {
    return (
      <div className="cg-error" role="alert">
        <span title={slot.error}>{vi.codegraph.targetGone(gone.slice(gone.lastIndexOf("#") + 1))}</span>
      </div>
    );
  }
  return (
    <div className="cg-error" role="alert">
      <span>{vi.codegraph.loadFailed(slot.error)}</span>
      <button type="button" onClick={onRetry}>{vi.codegraph.retry}</button>
    </div>
  );
}

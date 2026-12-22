import { vi } from "../../i18n/vi";
import type { Slot } from "../../state/codegraphStore";

export function SlotError({ slot, onRetry }: { slot: Slot<unknown>; onRetry(): void }) {
  if (!slot.error) return null;
  return (
    <div className="cg-error" role="alert">
      <span>{vi.codegraph.loadFailed(slot.error)}</span>
      <button type="button" onClick={onRetry}>{vi.codegraph.retry}</button>
    </div>
  );
}

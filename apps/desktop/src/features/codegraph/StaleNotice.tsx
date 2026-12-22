import { vi } from "../../i18n/vi";

/** Never reloads by itself: the reader may be in the middle of the list. */
export function StaleNotice({ shown, latest, onReload }: { shown?: number; latest?: number; onReload(): void }) {
  if (shown === undefined || latest === undefined || latest <= shown) return null;
  return (
    <div className="cg-note cg-actions" role="status">
      {vi.codegraph.stale(shown)}
      <button type="button" onClick={onReload}>{vi.codegraph.reloadData}</button>
    </div>
  );
}

import { useMemo } from "react";
import type { CodegraphMapResult, GraphSymbol } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { fileSelection, type GraphFilters, type GraphSelection, type Slot } from "../../state/codegraphStore";
import { FileList } from "./FileList";
import { GraphCanvas } from "./GraphCanvas";
import type { GraphLayout } from "./layout";
import { SlotError } from "./SlotError";

export function MapMode({
  viewKey,
  showList = true,
  map,
  layout,
  filters,
  selection,
  symbols,
  onSelect,
  onOpen,
  onRetry,
}: {
  /** Remembers the camera across mode and tab switches. */
  viewKey?: string;
  showList?: boolean;
  map: Slot<CodegraphMapResult>;
  layout?: GraphLayout;
  filters: GraphFilters;
  selection?: GraphSelection;
  symbols?: GraphSymbol[];
  onSelect(selection: GraphSelection | undefined): void;
  onOpen(selection: GraphSelection): void;
  onRetry(): void;
}) {
  const data = map.data;
  const files = useMemo(() => {
    const shown = new Set(filters.boundaries);
    return (data?.files ?? []).filter((file) => shown.has(file.boundary));
  }, [data, filters.boundaries]);
  // Hidden boundaries leave their cards out; positions of the rest stay.
  const visibleLayout = useMemo(
    () => layout && { frames: layout.frames, files: layout.files.filter((file) => filters.boundaries.includes(file.boundary)) },
    [layout, filters.boundaries],
  );

  return (
    <div className="cg-map">
      <SlotError slot={map} onRetry={onRetry} />
      {data?.truncated ? <p className="cg-note">{vi.codegraph.truncated(data.files.length, data.files_total)}</p> : null}
      {!data ? (
        map.error ? null : <p className="empty-state">{vi.common.loading}</p>
      ) : data.files.length === 0 ? (
        // Snapshot 0 answers before the first scan is done; a change event follows.
        <p className="empty-state">{data.snapshot === 0 ? vi.codegraph.stillIndexing : vi.codegraph.emptyMap}</p>
      ) : (
        <div className={showList ? "cg-map-body" : "cg-map-body cg-no-list"}>
          {showList ? <FileList
            files={files}
            selected={selection?.file}
            onSelect={(path) => onSelect(path === undefined ? undefined : fileSelection(path))}
            onOpen={(path) => onOpen(fileSelection(path))}
          /> : null}
          {visibleLayout ? (
            <GraphCanvas
              // A camera belongs to one workspace.
              key={viewKey}
              viewKey={viewKey}
              layout={visibleLayout}
              map={data}
              filters={filters}
              selection={selection}
              symbols={symbols}
              onSelect={onSelect}
              onOpen={onOpen}
            />
          ) : (
            <p className="empty-state">{vi.codegraph.layingOut}</p>
          )}
        </div>
      )}
    </div>
  );
}

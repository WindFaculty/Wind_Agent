import { useVirtualizer } from "@tanstack/react-virtual";
import { type KeyboardEvent, useEffect, useRef } from "react";
import type { GraphFile } from "../../generated/protocol";
import { vi } from "../../i18n/vi";

const ROW = 36;

/** Readable, keyboard-operable twin of the canvas. */
export function FileList({
  files,
  selected,
  onSelect,
  onOpen,
}: {
  files: GraphFile[];
  selected?: string;
  onSelect(path: string | undefined): void;
  onOpen(path: string): void;
}) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const rows = useVirtualizer({
    count: files.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW,
    overscan: 8,
    initialRect: { width: 240, height: 480 },
  });
  const current = files.findIndex((file) => file.path === selected);

  useEffect(() => {
    if (current >= 0) rows.scrollToIndex(current);
  }, [current]);

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (step) {
      const next = files[Math.min(files.length - 1, Math.max(0, current + step))];
      if (next) onSelect(next.path);
    } else if (event.key === "Enter" && selected) onOpen(selected);
    else if (event.key === "Escape") onSelect(undefined);
    else return;
    event.preventDefault();
  }

  return (
    <div
      ref={scrollRef}
      className="cg-list"
      role="listbox"
      tabIndex={0}
      aria-label={vi.codegraph.fileList(files.length)}
      aria-activedescendant={current >= 0 ? `cg-file-${current}` : undefined}
      onKeyDown={onKeyDown}
    >
      <div role="presentation" style={{ height: rows.getTotalSize(), position: "relative" }}>
        {rows.getVirtualItems().map((row) => {
          const file = files[row.index]!;
          const slash = file.path.lastIndexOf("/");
          return (
            <div
              key={file.path}
              id={`cg-file-${row.index}`}
              role="option"
              aria-selected={file.path === selected}
              aria-setsize={files.length}
              aria-posinset={row.index + 1}
              className="cg-row"
              style={{ position: "absolute", top: 0, left: 0, right: 0, height: ROW, transform: `translateY(${row.start}px)` }}
              title={file.path}
              onClick={() => onSelect(file.path)}
              onDoubleClick={() => onOpen(file.path)}
            >
              <span className="cg-row-name">{file.path.slice(slash + 1)}</span>
              <span className={`cg-badge cg-b-${file.boundary}`}>{vi.codegraph.boundaries[file.boundary]}</span>
              <span className="cg-row-path muted">{file.path.slice(0, Math.max(0, slash))}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

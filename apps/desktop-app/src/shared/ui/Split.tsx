import { useCallback, useRef, useState, type ReactNode } from "react";
import { cx } from "../lib/cx";

interface SplitProps {
  /** [first, second]; on `horizontal` the first sits left, on `vertical` on top. */
  children: [ReactNode, ReactNode];
  direction?: "horizontal" | "vertical";
  initial?: number;
  min?: number;
  max?: number;
  storageKey?: string;
  className?: string;
}

function readSize(storageKey: string | undefined, fallback: number, min: number, max: number): number {
  if (!storageKey) return fallback;
  try {
    const raw = globalThis.localStorage?.getItem(`windagent.split.${storageKey}`);
    const parsed = raw ? Number(raw) : NaN;
    if (Number.isFinite(parsed)) return Math.min(max, Math.max(min, parsed));
  } catch {
    // fall through
  }
  return fallback;
}

/**
 * Resizable two-pane workspace (`wind_agent_v1.md` section 8). Size is
 * persisted per `storageKey` so a workspace layout survives restarts.
 */
export function Split({
  children,
  direction = "horizontal",
  initial = 280,
  min = 180,
  max = 640,
  storageKey,
  className,
}: SplitProps) {
  const [size, setSize] = useState(() => readSize(storageKey, initial, min, max));
  const containerRef = useRef<HTMLDivElement>(null);
  const draggingRef = useRef(false);

  const onPointerDown = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      draggingRef.current = true;
      event.currentTarget.setPointerCapture(event.pointerId);
    },
    [],
  );

  const onPointerMove = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      if (!draggingRef.current || !containerRef.current) return;
      const rect = containerRef.current.getBoundingClientRect();
      const raw = direction === "horizontal" ? event.clientX - rect.left : event.clientY - rect.top;
      const next = Math.min(max, Math.max(min, raw));
      setSize(next);
    },
    [direction, max, min],
  );

  const onPointerUp = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      if (!draggingRef.current) return;
      draggingRef.current = false;
      event.currentTarget.releasePointerCapture(event.pointerId);
      if (storageKey) {
        try {
          globalThis.localStorage?.setItem(`windagent.split.${storageKey}`, String(Math.round(size)));
        } catch {
          // best effort
        }
      }
    },
    [size, storageKey],
  );

  const horizontal = direction === "horizontal";

  return (
    <div
      ref={containerRef}
      data-testid="split"
      className={cx("flex min-h-0 min-w-0", horizontal ? "flex-row" : "flex-col", className)}
    >
      <div className={cx("min-h-0 min-w-0 overflow-auto", horizontal ? "shrink-0" : "shrink-0")} style={horizontal ? { width: size } : { height: size }}>
        {children[0]}
      </div>
      <div
        role="separator"
        aria-orientation={horizontal ? "vertical" : "horizontal"}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        className={cx(
          "shrink-0 bg-transparent transition-colors hover:bg-accent/40",
          horizontal ? "w-1 cursor-col-resize border-x border-line" : "h-1 cursor-row-resize border-y border-line",
        )}
        style={{ touchAction: "none" }}
      />
      <div className="min-h-0 min-w-0 flex-1 overflow-auto">{children[1]}</div>
    </div>
  );
}

/**
 * The five presentational atoms the old renderer built with `createElement` on
 * every repaint (`ui/core.js:97-121`, `ui/panels.js:171-179`).
 */
import type { CSSProperties, ReactNode } from "react";
import { badgeClass, orUnknown } from "../lib/format";

export function Badge({ state }: { state: string }) {
  return <span className={`badge ${badgeClass(state)}`.trim()}>{state}</span>;
}

/**
 * `id` is accepted because several of these lines are still the stable handle
 * the ported tests query (`run-tree-summary`, `run-empty`). The element and the
 * string that finds it now live in one file, so the id cannot point at nothing.
 */
export function Muted({
  children,
  id,
  className,
  style,
}: {
  children: ReactNode;
  id?: string;
  className?: string;
  style?: CSSProperties;
}) {
  return (
    <p className={`muted ${className ?? ""}`.trim()} id={id} style={style}>
      {children}
    </p>
  );
}

export function Subhead({
  children,
  id,
  className,
  style,
}: {
  children: ReactNode;
  id?: string;
  className?: string;
  style?: CSSProperties;
}) {
  return (
    <h3 id={id} className={className} style={style}>
      {children}
    </h3>
  );
}

/** One `ui/core.js:111` row. `orUnknown` keeps an absent value off the screen. */
export function KeyValue({ label, value }: { label: string; value: unknown }) {
  return (
    <div className="kv">
      <span>{label}</span>
      <span>{orUnknown(value)}</span>
    </div>
  );
}

/**
 * The `ui/panels.js:171-179` JSON block. An empty object and a null both render
 * as the caller's fallback, because "there is nothing here" and "we were told
 * nothing" should not look the same on screen.
 */
export function JsonBlock({ value, fallback }: { value: unknown; fallback: string }) {
  const empty =
    value == null
      || (typeof value === "object" && !Array.isArray(value) && Object.keys(value).length === 0);
  return <pre>{empty ? fallback : JSON.stringify(value, null, 2)}</pre>;
}

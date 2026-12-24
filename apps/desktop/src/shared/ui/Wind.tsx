import { useMemo } from "react";
import { cx } from "@/shared/lib/cx";
import css from "./Wind.module.css";

function gust(index: number, lines: number): string {
  const y = 8 + (index * 64) / Math.max(1, lines - 1);
  const a = 5 + ((index * 7) % 9);
  return `M${(index * 23) % 50} ${y}C70 ${y - a * 2.4} 120 ${y + a * 2.4} 190 ${y}S${280 + index * 6} ${y - a} ${320 - ((index * 31) % 70)} ${y}`;
}

/** The sign of a voice: still when idle, blowing while someone listens. */
export function Wind({ live = false, lines = 7, className }: { live?: boolean; lines?: number; className?: string | undefined }) {
  const paths = useMemo(() => Array.from({ length: lines }, (_, index) => gust(index, lines)), [lines]);
  return (
    <svg className={cx(css.wind, live && css.live, className)} viewBox="0 0 320 80" preserveAspectRatio="none" aria-hidden="true">
      {paths.map((d) => (
        <path key={d} d={d} />
      ))}
    </svg>
  );
}

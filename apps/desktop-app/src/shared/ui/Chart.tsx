import { useId, useMemo, type ReactNode } from "react";
import { cx } from "../lib/cx";
import type { ChartPoint, Series, ToneName } from "../types/common";

const TONE_STROKE: Record<ToneName, string> = {
  neutral: "var(--tone-muted)",
  accent: "var(--tone-accent)",
  info: "var(--tone-info)",
  ok: "var(--tone-ok)",
  warn: "var(--tone-warn)",
  bad: "var(--tone-bad)",
};

function scale(points: ChartPoint[], width: number, height: number): string {
  if (points.length === 0) return "";
  const xs = points.map((point) => point.t);
  const ys = points.map((point) => point.v);
  const minX = Math.min(...xs);
  const maxX = Math.max(...xs);
  const maxY = Math.max(...ys, 0);
  const spanX = maxX - minX || 1;
  const spanY = maxY || 1;
  return points
    .map((point, index) => {
      const x = (index / Math.max(1, points.length - 1)) * width;
      const y = height - (point.v / spanY) * height;
      void minX;
      void spanX;
      return `${index === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
}

/** Inline trend for metric cards. */
export function Sparkline({
  points,
  width = 96,
  height = 24,
  tone = "accent",
  className,
}: {
  points: ChartPoint[];
  width?: number;
  height?: number;
  tone?: ToneName;
  className?: string;
}) {
  const path = useMemo(() => scale(points, width, height), [points, width, height]);
  if (points.length < 2) return <div className={cx("h-6 w-24", className)} />;
  return (
    <svg width={width} height={height} className={className} aria-hidden="true">
      <path d={path} fill="none" stroke={TONE_STROKE[tone]} strokeWidth="1.5" />
    </svg>
  );
}

interface AreaChartProps {
  series: Series[];
  height?: number;
  valueFormat?: (value: number) => string;
  className?: string;
  legend?: boolean;
}

/** Multi-series area/line chart. SVG by hand; no chart dependency. */
export function AreaChart({ series, height = 140, valueFormat = (value) => String(Math.round(value)), className, legend = true }: AreaChartProps) {
  const gradientId = useId();
  const width = 640;
  const maxY = Math.max(1, ...series.flatMap((item) => item.points.map((point) => point.v)));
  const paths = series.map((item) => ({ ...item, d: scale(item.points, width, height - 14) }));

  if (series.every((item) => item.points.length < 2)) {
    return <div className={cx("flex h-32 items-center justify-center text-xs text-subtle", className)}>not enough points to chart</div>;
  }

  return (
    <div className={cx("flex flex-col gap-1.5", className)}>
      <svg viewBox={`0 0 ${width} ${height}`} className="w-full" role="img" aria-label="time series">
        <defs>
          {series.map((item, index) => (
            <linearGradient key={item.id} id={`${gradientId}-${index}`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={TONE_STROKE[item.tone ?? "accent"]} stopOpacity="0.28" />
              <stop offset="100%" stopColor={TONE_STROKE[item.tone ?? "accent"]} stopOpacity="0.02" />
            </linearGradient>
          ))}
        </defs>
        {[0.25, 0.5, 0.75].map((ratio) => (
          <line key={ratio} x1="0" x2={width} y1={(height - 14) * ratio} y2={(height - 14) * ratio} stroke="var(--tone-line)" strokeDasharray="2 4" />
        ))}
        {paths.map((item, index) => (
          <g key={item.id}>
            <path d={`${item.d} L ${width},${height - 14} L 0,${height - 14} Z`} fill={`url(#${gradientId}-${index})`} stroke="none" />
            <path d={item.d} fill="none" stroke={TONE_STROKE[item.tone ?? "accent"]} strokeWidth="1.6" />
          </g>
        ))}
        <text x="0" y={height - 2} className="fill-[var(--tone-subtle)] font-mono text-[9px]">
          max {valueFormat(maxY)}
        </text>
        <text x={width} y={height - 2} textAnchor="end" className="fill-[var(--tone-subtle)] font-mono text-[9px]">
          0
        </text>
      </svg>
      {legend && series.length > 0 ? (
        <div className="flex flex-wrap items-center gap-3">
          {series.map((item) => (
            <span key={item.id} className="inline-flex items-center gap-1.5 text-[10.5px] text-muted">
              <span className="h-1.5 w-3 rounded-full" style={{ background: TONE_STROKE[item.tone ?? "accent"] }} />
              {item.label}
            </span>
          ))}
        </div>
      ) : null}
    </div>
  );
}

interface BarChartProps {
  data: { label: string; value: number; tone?: ToneName; hint?: string }[];
  valueFormat?: (value: number) => string;
  className?: string;
}

export function BarChart({ data, valueFormat = (value) => String(Math.round(value)), className }: BarChartProps) {
  const max = Math.max(1, ...data.map((item) => item.value));
  if (data.length === 0) return null;
  return (
    <div className={cx("flex flex-col gap-1.5", className)}>
      {data.map((item) => (
        <div key={item.label} className="flex items-center gap-2" title={item.hint}>
          <span className="w-32 shrink-0 truncate text-right font-mono text-[10.5px] text-muted">{item.label}</span>
          <div className="h-3 flex-1 overflow-hidden rounded-sm bg-surface-3">
            <div
              className="h-full rounded-sm"
              style={{ width: `${(item.value / max) * 100}%`, background: TONE_STROKE[item.tone ?? "accent"] }}
            />
          </div>
          <span className="w-16 shrink-0 text-right font-mono text-[10.5px] text-text">{valueFormat(item.value)}</span>
        </div>
      ))}
    </div>
  );
}

export function ChartFrame({ title, actions, children }: { title: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-line bg-surface-1 p-3.5">
      <div className="flex items-center gap-2">
        <h3 className="flex-1 font-mono text-[10.5px] font-semibold uppercase tracking-widest text-muted">{title}</h3>
        {actions}
      </div>
      {children}
    </div>
  );
}

import { useEffect, useRef, useState } from "react";
import type {
  CodegraphTraceGetResult,
  CodegraphTraceListResult,
  GraphNodeRef,
  GraphTraceSpan,
  GraphTraceSummary,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { Slot } from "../../state/codegraphStore";
import { SlotError } from "./SlotError";

const t = vi.codegraph;

export interface SpanRow {
  span: GraphTraceSpan;
  depth: number;
  /** Percent of the trace duration. */
  left: number;
  width: number;
  /** Its parent was dropped from the recording. */
  orphan: boolean;
}

/** Parent-first order; spans whose parent was dropped become roots. */
export function waterfall(spans: GraphTraceSpan[], durationUs: number): SpanRow[] {
  const ids = new Set(spans.map((span) => span.span_id));
  const children = new Map<number | undefined, GraphTraceSpan[]>();
  for (const span of spans) {
    const parent = span.parent_id !== undefined && ids.has(span.parent_id) ? span.parent_id : undefined;
    const group = children.get(parent);
    if (group) group.push(span);
    else children.set(parent, [span]);
  }
  const total = Math.max(1, durationUs, ...spans.map((span) => span.start_us + (span.duration_us ?? 0)));
  const rows: SpanRow[] = [];
  const walk = (parent: number | undefined, depth: number): void => {
    for (const span of (children.get(parent) ?? []).sort((a, b) => a.start_us - b.start_us)) {
      rows.push({
        span,
        depth,
        left: (span.start_us / total) * 100,
        width: (Math.max(0, span.duration_us ?? total - span.start_us) / total) * 100,
        orphan: span.parent_id !== undefined && !ids.has(span.parent_id),
      });
      walk(span.span_id, depth + 1);
    }
  };
  walk(undefined, 0);
  return rows;
}

const decimals = (value: number, digits: number): string =>
  value.toLocaleString("vi-VN", { minimumFractionDigits: digits, maximumFractionDigits: digits });

export function formatDuration(us: number): string {
  if (us >= 1_000_000) return t.seconds(decimals(us / 1_000_000, 2));
  if (us >= 1_000) return t.millis(decimals(us / 1_000, 1));
  return t.micros(us);
}

export interface TraceView {
  name: string;
  errorsOnly: boolean;
  slowest: boolean;
}

/** The host lists newest first; that order stays unless the slowest are asked for. */
export function visibleTraces(traces: GraphTraceSummary[], view: TraceView): GraphTraceSummary[] {
  const needle = view.name.trim().toLowerCase();
  const kept = traces.filter((item) => (!view.errorsOnly || item.error) && item.name.toLowerCase().includes(needle));
  return view.slowest ? kept.sort((a, b) => b.duration_us - a.duration_us) : kept;
}

const REFRESH_MS = 2_000;

export function RuntimeMode({ enabled, traces, trace, onToggle, onList, onTrace, onPick }: {
  enabled: boolean;
  traces: Slot<CodegraphTraceListResult>;
  trace: Slot<CodegraphTraceGetResult>;
  onToggle(enabled: boolean): void;
  onList(): void;
  onTrace(traceId: string): void;
  onPick(node: GraphNodeRef): void;
}) {
  const list = traces.data?.traces;
  const picked = useRef<string | undefined>(undefined);
  const [filter, setFilter] = useState<TraceView>({ name: "", errorsOnly: false, slowest: false });
  const shown = list && visibleTraces(list, filter);
  const pick = (id: string): void => {
    picked.current = id;
    onTrace(id);
  };
  const reload = useRef(onList);
  reload.current = onList;
  // This component only exists while the tab and mode are showing.
  useEffect(() => {
    if (!enabled) return;
    const timer = setInterval(() => {
      if (!document.hidden) reload.current();
    }, REFRESH_MS);
    return () => clearInterval(timer);
  }, [enabled]);
  const detail = trace.data;
  return (
    <div className="cg-pane">
      <div className="cg-actions">
        <label>
          <input type="checkbox" checked={enabled} onChange={() => onToggle(!enabled)} /> {t.record}
        </label>
        <button type="button" onClick={onList}>{t.reload}</button>
      </div>
      <SlotError slot={traces} onRetry={onList} />
      {!list && traces.loading ? <p className="muted">{vi.common.loading}</p> : null}
      {list?.length === 0 ? <p className="empty-state">{enabled ? t.tracesWaiting : t.tracesEmpty}</p> : null}
      {list?.length ? (
        <div className="cg-actions">
          <input
            type="search"
            value={filter.name}
            placeholder={t.traceFilter}
            aria-label={t.traceFilter}
            onChange={(event) => setFilter({ ...filter, name: event.target.value })}
          />
          <label>
            <input type="checkbox" checked={filter.errorsOnly} onChange={() => setFilter({ ...filter, errorsOnly: !filter.errorsOnly })} />{" "}
            {t.errorsOnly}
          </label>
          <select aria-label={t.traceSort} value={filter.slowest ? "slow" : "new"} onChange={(event) => setFilter({ ...filter, slowest: event.target.value === "slow" })}>
            <option value="new">{t.newestFirst}</option>
            <option value="slow">{t.slowestFirst}</option>
          </select>
        </div>
      ) : null}
      {list?.length && shown?.length === 0 ? <p className="empty-state">{t.tracesFiltered}</p> : null}
      {shown?.length ? (
        <ul className="cg-edges cg-traces" aria-label={t.traceList}>
          {shown.map((item) => (
            <li key={item.trace_id}>
              <button type="button" className={item.error ? "ghost cg-link cg-trace-failed" : "ghost cg-link"} aria-pressed={detail?.summary.trace_id === item.trace_id} onClick={() => pick(item.trace_id)}>
                <span className="cg-row-name">{item.name}</span>
                <span>{formatDuration(item.duration_us)}</span>
                <span className="muted">{t.spanCount(item.spans)}</span>
                {item.error ? <span className="cg-badge cg-b-test">{t.error}</span> : null}
                <span className="cg-row-path muted">{new Date(item.started_ms).toLocaleString("vi-VN")}</span>
              </button>
            </li>
          ))}
        </ul>
      ) : null}
      <SlotError slot={trace} onRetry={() => (picked.current ? onTrace(picked.current) : onList())} />
      {detail ? (
        <section aria-label={t.waterfall}>
          <h4>{t.traceTitle(detail.summary.name, detail.build)}</h4>
          {detail.summary.dropped_spans > 0 ? <p className="cg-note">{t.droppedSpans(detail.summary.dropped_spans)}</p> : null}
          <ul className="cg-edges">
            {waterfall(detail.spans, detail.summary.duration_us).map(({ span, depth, left, width, orphan }) => (
              <li key={span.span_id}>
                <button type="button" className="ghost cg-span" disabled={!span.node} title={span.node ? undefined : t.spanUnlinked} onClick={() => span.node && onPick(span.node)}>
                  <span className="cg-row-name" style={{ paddingLeft: depth * 14 }}>
                    {span.name}
                    {span.error ? <span className="cg-badge cg-b-test">{t.error}</span> : null}
                    {orphan ? <span className="cg-badge cg-warn">{t.orphan}</span> : null}
                  </span>
                  <span className="cg-track" aria-hidden="true">
                    <span className={span.error ? "cg-fill cg-failed" : "cg-fill"} style={{ marginLeft: `${left}%`, width: `${width}%` }} />
                  </span>
                  <span>{span.duration_us === undefined ? t.stillOpen : formatDuration(span.duration_us)}</span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </div>
  );
}

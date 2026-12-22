import type { CodegraphFlowResult, GraphFlowStep, GraphNodeRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { FlowView, GraphSelection, Slot } from "../../state/codegraphStore";
import { SlotError } from "./SlotError";

const t = vi.codegraph;

function StepRow({ step, view, onPick, onOpen }: {
  step: GraphFlowStep;
  view: FlowView;
  onPick(node: GraphNodeRef): void;
  onOpen(file: string, line: number): void;
}) {
  const external = step.stop === "external";
  return (
    <li className="cg-step" style={{ marginLeft: (step.depth - 1) * 20 }}>
      <span className="cg-step-no">{step.index + 1}</span>
      <div>
        {step.control.map((frame, index) => (
          <span key={index} className="cg-badge" title={t.lineNumber(frame.line)}>
            {t.controls[frame.kind]} {frame.label}
          </span>
        ))}
        {step.awaited ? <span className="cg-badge">{t.awaited}</span> : null}
        <button type="button" className="ghost cg-step-name" disabled={external} onClick={() => onPick(step.node)}>
          {step.node.name}
        </button>
        {step.status === "ambiguous" ? <span className="cg-badge cg-warn">{t.ambiguous}</span> : null}
        {step.observed ? <span className="cg-badge">{t.observed}</span> : null}
        {step.stop ? <span className="cg-badge cg-warn">{t.stops[step.stop]}</span> : null}
        <button type="button" className="ghost cg-where" onClick={() => onOpen(step.call_file, step.call_line)}>
          {t.location(step.call_file, step.call_line)}
        </button>
        {view === "data" ? (
          <dl className="cg-data">
            <dt>{t.dataIn}</dt>
            <dd>{step.args.length ? step.args.map((arg, index) => <code key={index}>{arg}</code>) : t.none}</dd>
            <dt>{t.dataOut}</dt>
            <dd>{step.bound_to ? <code>{step.bound_to}</code> : t.unused}</dd>
          </dl>
        ) : null}
      </div>
    </li>
  );
}

export function FlowMode({ flow, view, selection, onView, onStart, onPick, onOpen }: {
  flow: Slot<CodegraphFlowResult>;
  view: FlowView;
  selection?: GraphSelection;
  onView(view: FlowView): void;
  onStart(symbolId: string): void;
  onPick(node: GraphNodeRef): void;
  onOpen(file: string, line: number): void;
}) {
  const symbol = selection && selection.target !== selection.file ? selection : undefined;
  const data = flow.data;
  return (
    <div className="cg-pane">
      <div className="cg-actions">
        <div className="cg-modes" role="group" aria-label={t.flowViewLabel}>
          {(["order", "data"] as const).map((item) => (
            <button key={item} type="button" aria-pressed={view === item} onClick={() => onView(item)}>
              {t.flowViews[item]}
            </button>
          ))}
        </div>
        {symbol ? (
          <button type="button" onClick={() => onStart(symbol.target)}>{t.startFrom(symbol.name)}</button>
        ) : null}
      </div>
      <SlotError slot={flow} onRetry={() => (data?.entry.symbol_id ?? symbol?.target) && onStart((data?.entry.symbol_id ?? symbol?.target)!)} />
      {flow.loading && !data ? <p className="muted">{vi.common.loading}</p> : null}
      {!data && !flow.loading && !flow.error ? <p className="empty-state">{t.flowEmpty}</p> : null}
      {data ? (
        <>
          <h3>
            {data.entry.name}
            <code className="cg-params">({data.entry_params.join(", ")})</code>
          </h3>
          {data.truncated ? <p className="cg-note">{t.flowTruncated}</p> : null}
          {data.steps.length === 0 ? <p className="muted">{t.flowNoSteps}</p> : null}
          <ol className="cg-steps">
            {data.steps.map((step) => (
              <StepRow key={step.index} step={step} view={view} onPick={onPick} onOpen={onOpen} />
            ))}
          </ol>
        </>
      ) : null}
    </div>
  );
}

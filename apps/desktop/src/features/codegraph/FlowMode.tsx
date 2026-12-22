import type { CodegraphFlowResult, CodegraphSearchResult, GraphFlowStep, GraphNodeRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { FlowView, GraphSelection, Slot } from "../../state/codegraphStore";
import { SlotError } from "./SlotError";
import { StaleNotice } from "./StaleNotice";

const t = vi.codegraph;

/** One call the graph cannot settle arrives as one step per candidate: keep them together. */
export function groupSteps(steps: GraphFlowStep[]): GraphFlowStep[][] {
  const groups: GraphFlowStep[][] = [];
  for (const step of steps) {
    const last = groups.at(-1)?.[0];
    const same =
      last !== undefined &&
      step.status === "ambiguous" &&
      last.status === "ambiguous" &&
      step.node.name === last.node.name &&
      step.call_file === last.call_file &&
      step.call_line === last.call_line &&
      step.depth === last.depth;
    if (same) groups.at(-1)!.push(step);
    else groups.push([step]);
  }
  return groups;
}

function StepRow({ step, others = [], view, onPick, onOpen }: {
  step: GraphFlowStep;
  /** Further candidates of the same ambiguous call. */
  others?: GraphFlowStep[];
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
        {others.length === 0 ? (
          <button type="button" className="ghost cg-step-name" disabled={external} onClick={() => onPick(step.node)}>
            {step.node.name}
          </button>
        ) : (
          <code className="cg-step-name">{step.node.name}</code>
        )}
        {step.status === "ambiguous" ? <span className="cg-badge cg-warn">{t.ambiguous}</span> : null}
        {step.observed ? <span className="cg-badge">{t.observed}</span> : null}
        {step.stop ? <span className="cg-badge cg-warn">{t.stops[step.stop]}</span> : null}
        <button type="button" className="ghost cg-where" onClick={() => onOpen(step.call_file, step.call_line)}>
          {t.location(step.call_file, step.call_line)}
        </button>
        {others.length > 0 ? (
          <details className="cg-candidates">
            <summary>{t.candidates(others.length + 1)}</summary>
            <ul>
              {[step, ...others].map((candidate) => (
                <li key={candidate.index}>
                  <button type="button" className="ghost cg-where" disabled={candidate.stop === "external"} onClick={() => onPick(candidate.node)}>
                    {candidate.node.name} · {t.location(candidate.node.file, candidate.node.line)}
                  </button>
                </li>
              ))}
            </ul>
          </details>
        ) : null}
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

export function FlowMode({ flow, view, selection, latest, depth, goal, goalQuery, goalHits, onView, onStart, onDepth, onGoalQuery, onGoal, onPick, onOpen }: {
  flow: Slot<CodegraphFlowResult>;
  view: FlowView;
  selection?: GraphSelection;
  /** Newest published snapshot. */
  latest?: number;
  depth: number;
  goal?: { target: string; label: string };
  goalQuery: string;
  goalHits: Slot<CodegraphSearchResult>;
  onDepth(depth: number): void;
  onGoalQuery(query: string): void;
  onGoal(goal: { target: string; label: string } | null): void;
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
        <label>
          {t.depth}{" "}
          <select value={depth} onChange={(event) => onDepth(Number(event.target.value))}>
            {Array.from({ length: 12 }, (_, index) => index + 1).map((value) => (
              <option key={value} value={value}>{value}</option>
            ))}
          </select>
        </label>
        {goal ? (
          <button type="button" aria-label={t.clearGoal(goal.label)} onClick={() => onGoal(null)}>
            {t.goalIs(goal.label)} ×
          </button>
        ) : (
          <div className="cg-search">
            <input
              type="search"
              value={goalQuery}
              placeholder={t.goalSearch}
              aria-label={t.goalSearch}
              onChange={(event) => onGoalQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape") onGoalQuery("");
                const first = goalHits.data?.hits[0]?.node;
                if (event.key === "Enter" && goalQuery.trim() && first) onGoal({ target: first.symbol_id ?? first.file, label: first.name });
              }}
            />
            {goalQuery.trim() && goalHits.data ? (
              <div className="cg-hits">
                {goalHits.data.hits.length === 0 ? <p className="muted">{t.noHits}</p> : null}
                <ul>
                  {goalHits.data.hits.map((hit) => (
                    <li key={hit.node.symbol_id ?? hit.node.file}>
                      <button type="button" className="ghost cg-link" onClick={() => onGoal({ target: hit.node.symbol_id ?? hit.node.file, label: hit.node.name })}>
                        <span className="cg-row-name">{hit.node.name}</span>
                        <span className="cg-row-path muted">{t.location(hit.node.file, hit.node.line)}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        )}
      </div>
      <StaleNotice shown={data?.snapshot} latest={latest} onReload={() => data?.entry.symbol_id && onStart(data.entry.symbol_id)} />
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
          {data.steps.length === 0 ? <p className="muted">{goal ? t.goalUnreached : t.flowNoSteps}</p> : null}
          <ol className="cg-steps">
            {groupSteps(data.steps).map(([step, ...others]) => (
              <StepRow key={step!.index} step={step!} others={others} view={view} onPick={onPick} onOpen={onOpen} />
            ))}
          </ol>
        </>
      ) : null}
    </div>
  );
}

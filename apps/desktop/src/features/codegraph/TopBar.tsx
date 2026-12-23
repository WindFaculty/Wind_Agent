import { useState } from "react";
import type { CodegraphSearchResult, CodegraphStatusResult, GraphSearchHit } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { BOUNDARIES, EDGE_KINDS, type CodegraphMode, type GraphFilters, type Slot } from "../../state/codegraphStore";
import { SlotError } from "./SlotError";

const t = vi.codegraph;
export const MODES: CodegraphMode[] = ["map", "flow", "runtime", "impact"];

function toggled<T>(all: T[], current: T[], item: T): T[] {
  return all.filter((value) => (value === item ? !current.includes(value) : current.includes(value)));
}

export function TopBar({
  mode,
  filters,
  query,
  search,
  status,
  actionError,
  panels,
  onPanel,
  onMode,
  onQuery,
  onHit,
  onFilters,
  onSemantic,
  onRetry,
}: {
  mode: CodegraphMode;
  filters: GraphFilters;
  query: string;
  search: Slot<CodegraphSearchResult>;
  status: Slot<CodegraphStatusResult>;
  actionError?: string;
  panels: { list: boolean; detail: boolean };
  onPanel(panel: "list" | "detail"): void;
  onMode(mode: CodegraphMode): void;
  onQuery(query: string): void;
  onHit(hit: GraphSearchHit): void;
  onFilters(patch: Partial<GraphFilters>): void;
  onSemantic(): void;
  onRetry(): void;
}) {
  const info = status.data;
  const [confirming, setConfirming] = useState(false);
  return (
    <header className="cg-top">
      <div className="cg-bar">
        <div className="cg-modes" role="group" aria-label={t.modeLabel}>
          {MODES.map((item) => (
            <button key={item} type="button" aria-pressed={item === mode} data-testid={`codegraph-mode-${item}`} onClick={() => onMode(item)}>
              {t.modes[item]}
            </button>
          ))}
        </div>
        <div className="cg-search">
          <input
            type="search"
            value={query}
            placeholder={t.search}
            aria-label={t.search}
            onChange={(event) => onQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") onQuery("");
              if (event.key === "Enter" && search.data?.hits[0]) onHit(search.data.hits[0]);
            }}
          />
          {query.trim() && (search.data || search.error) ? (
            <div className="cg-hits">
              <SlotError slot={search} onRetry={() => onQuery(query)} />
              {search.data?.hits.length === 0 ? <p className="muted">{t.noHits}</p> : null}
              <ul>
                {search.data?.hits.map((hit) => (
                  <li key={hit.node.symbol_id ?? hit.node.file}>
                    <button type="button" className="ghost cg-link" onClick={() => onHit(hit)}>
                      <span className="cg-row-name">{hit.node.name}</span>
                      <span className={`cg-badge cg-b-${hit.boundary}`}>{t.boundaries[hit.boundary]}</span>
                      <span className="cg-row-path muted">{t.location(hit.node.file, hit.node.line)}</span>
                      <span className="muted">{t.hitReason(hit.reason)}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
        </div>
        <div className="cg-modes">
          {mode === "map" ? (
            <button type="button" aria-pressed={panels.list} onClick={() => onPanel("list")}>{t.showList}</button>
          ) : null}
          <button type="button" aria-pressed={panels.detail} onClick={() => onPanel("detail")}>{t.showDetail}</button>
        </div>
        <details className="cg-filters">
          <summary>{t.filters}</summary>
          <div>
            <fieldset>
              <legend>{t.edgeKinds}</legend>
              {EDGE_KINDS.map((kind) => (
                <label key={kind}>
                  <input type="checkbox" checked={filters.kinds.includes(kind)} onChange={() => onFilters({ kinds: toggled(EDGE_KINDS, filters.kinds, kind) })} />
                  {t.kinds[kind]}
                </label>
              ))}
            </fieldset>
            <fieldset>
              <legend>{t.boundaryLabel}</legend>
              {BOUNDARIES.map((boundary) => (
                <label key={boundary}>
                  <input type="checkbox" checked={filters.boundaries.includes(boundary)} onChange={() => onFilters({ boundaries: toggled(BOUNDARIES, filters.boundaries, boundary) })} />
                  {t.boundaries[boundary]}
                </label>
              ))}
            </fieldset>
            <label>
              <input type="checkbox" checked={filters.showTests} onChange={() => onFilters({ showTests: !filters.showTests })} />
              {t.showTests}
            </label>
            <label>
              <input type="checkbox" checked={filters.resolvedOnly} onChange={() => onFilters({ resolvedOnly: !filters.resolvedOnly })} />
              {t.resolvedOnly}
            </label>
          </div>
        </details>
      </div>
      <div className="cg-status" role="status">
        {info ? (
          <>
            <span title={t.snapshot(info.snapshot)}>{t.states[info.state]}</span>
            <span>{t.semantic[info.semantic]}</span>
            {info.semantic === "idle" || info.semantic === "stale" || info.semantic === "failed" || info.semantic === "ready" ? (
              <>
                <span className="cg-tipped">
                  <button type="button" aria-describedby="cg-analyze-cost" title={t.analyzeCost} onClick={() => setConfirming(true)}>
                    {t.analyzeRust}
                  </button>
                  <span id="cg-analyze-cost" role="tooltip" className="cg-tip">{t.analyzeCost}</span>
                </span>
                {confirming ? (
                  <span className="cg-note cg-actions" role="alertdialog" aria-label={t.analyzeRust}>
                    {t.analyzeCost}
                    <button type="button" autoFocus onClick={() => { setConfirming(false); onSemantic(); }}>{t.confirmStart}</button>
                    <button type="button" onClick={() => setConfirming(false)}>{t.cancel}</button>
                  </span>
                ) : null}
              </>
            ) : null}
            {info.skipped_total > 0 ? (
              <span title={info.skipped.map((item) => t.skippedFile(item.path, item.reason)).join("\n")}>{t.skipped(info.skipped_total)}</span>
            ) : null}
            {info.message ? <span className="cg-note" title={info.message}>{t.hostMessage(info.message)}</span> : null}
          </>
        ) : (
          <span className="muted">{vi.common.loading}</span>
        )}
      </div>
      <SlotError slot={status} onRetry={onRetry} />
      {actionError ? <div className="cg-error" role="alert">{t.actionFailed(actionError)}</div> : null}
    </header>
  );
}

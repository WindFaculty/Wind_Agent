import type { CodegraphInspectResult, GraphEdge, GraphEdgeKind, GraphNodeRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { GraphSelection, Slot } from "../../state/codegraphStore";
import { SlotError } from "./SlotError";

const t = vi.codegraph;

const GROUPS: { id: "calls" | "imports" | "events"; kinds: GraphEdgeKind[] }[] = [
  { id: "calls", kinds: ["call", "rpc", "render"] },
  { id: "imports", kinds: ["import"] },
  { id: "events", kinds: ["emit", "subscribe"] },
];

function EdgeList({
  title,
  edges,
  end,
  onPick,
}: {
  title: string;
  edges: GraphEdge[];
  end: "from" | "to";
  onPick(node: GraphNodeRef): void;
}) {
  return (
    <section>
      <h4>{t.counted(title, edges.length)}</h4>
      {edges.length === 0 ? <p className="muted">{t.none}</p> : null}
      <ul className="cg-edges">
        {edges.map((edge, index) => (
          <li key={index}>
            <button type="button" className="ghost cg-link" onClick={() => onPick(edge[end])}>
              <span className="cg-row-name">{edge[end].name}</span>
              <span className="cg-badge">{t.kinds[edge.kind]}</span>
              {edge.status === "ambiguous" ? <span className="cg-badge cg-warn">{t.ambiguous}</span> : null}
              {edge.observed ? <span className="cg-badge">{t.observed}</span> : null}
              <span className="cg-row-path muted">{t.location(edge.from.file, edge.line)}</span>
              <code className="cg-snippet">{edge.snippet}</code>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** The host truncates per direction, so group counts cover what is loaded. */
function Truncated({ shown, total, onMore }: { shown: number; total: number; onMore(): void }) {
  if (shown >= total) return null;
  return (
    <p className="muted">
      {t.shownOf(shown, total)} {shown < 500 ? <button type="button" onClick={onMore}>{t.showMore}</button> : null}
    </p>
  );
}

export function DetailPanel({
  selection,
  inspect,
  onPick,
  onOpen,
  onRetry,
  onFlow,
  onImpact,
  onMore,
}: {
  selection?: GraphSelection;
  inspect: Slot<CodegraphInspectResult>;
  onPick(node: GraphNodeRef): void;
  onOpen(selection: GraphSelection): void;
  onRetry(): void;
  onFlow(symbolId: string): void;
  onImpact(target: string): void;
  onMore(direction: "in" | "out"): void;
}) {
  if (!selection) {
    return (
      <aside className="cg-detail" aria-label={t.detail}>
        <p className="empty-state">{t.pickNode}</p>
      </aside>
    );
  }
  const data = inspect.data;
  const isSymbol = selection.target !== selection.file;
  return (
    <aside className="cg-detail" aria-label={t.detail}>
      <header>
        <h3>{selection.name}</h3>
        <p className="muted cg-path">{t.location(selection.file, selection.line)}</p>
        <div className="cg-actions">
          <button type="button" onClick={() => onOpen(selection)}>{t.openFile}</button>
          {isSymbol ? <button type="button" onClick={() => onFlow(selection.target)}>{t.viewFlow}</button> : null}
          <button type="button" onClick={() => onImpact(selection.target)}>{t.viewImpact}</button>
        </div>
      </header>
      <SlotError slot={inspect} onRetry={onRetry} />
      {inspect.loading && !data ? <p className="muted">{vi.common.loading}</p> : null}
      {data ? (
        <>
          <p className="muted">
            <span className={`cg-badge cg-b-${data.file.boundary}`}>{t.boundaries[data.file.boundary]}</span>{" "}
            {t.fileFacts(data.file.lines, data.file.symbols)}
          </p>
          {data.file.partial ? <p className="cg-note">{t.partial}</p> : null}
          <section>
            <h4>{t.symbols}</h4>
            <ul className="cg-edges">
              {data.symbols.map((symbol) => (
                <li key={symbol.id}>
                  <button
                    type="button"
                    className="ghost cg-link"
                    aria-pressed={symbol.id === selection.target}
                    title={symbol.signature}
                    onClick={() =>
                      onPick({ file: selection.file, symbol_id: symbol.id, name: symbol.name, line: symbol.start_line })
                    }
                  >
                    <span className="cg-row-name">{symbol.owner ? `${symbol.owner}.${symbol.name}` : symbol.name}</span>
                    <span className="muted">{t.lineNumber(symbol.start_line)}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
          {GROUPS.map(({ id, kinds }) => {
            const incoming = data.incoming.filter((edge) => kinds.includes(edge.kind));
            const outgoing = data.outgoing.filter((edge) => kinds.includes(edge.kind));
            if (id !== "calls" && incoming.length + outgoing.length === 0) return null;
            return (
              <div key={id} className="cg-group">
                <h4>{t.edgeGroups[id].title}</h4>
                <EdgeList title={t.edgeGroups[id].incoming} edges={incoming} end="from" onPick={onPick} />
                <EdgeList title={t.edgeGroups[id].outgoing} edges={outgoing} end="to" onPick={onPick} />
              </div>
            );
          })}
          <Truncated shown={data.incoming.length} total={data.incoming_total} onMore={() => onMore("in")} />
          <Truncated shown={data.outgoing.length} total={data.outgoing_total} onMore={() => onMore("out")} />
        </>
      ) : null}
    </aside>
  );
}

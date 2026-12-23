import { useState } from "react";
import type { CodegraphImpactResult, GraphImpactItem, GraphNodeRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { GraphSelection, Slot } from "../../state/codegraphStore";
import { SlotError } from "./SlotError";
import { StaleNotice } from "./StaleNotice";

const t = vi.codegraph;

export type ImpactGroup = "changed" | "direct" | "indirect" | "tests";

export function groupImpact(data: CodegraphImpactResult): Record<Exclude<ImpactGroup, "changed">, GraphImpactItem[]> {
  return {
    direct: data.items.filter((item) => !item.is_test && item.level === "direct"),
    indirect: data.items.filter((item) => !item.is_test && item.level === "indirect"),
    tests: data.items.filter((item) => item.is_test && item.level !== "changed"),
  };
}

const keyOf = (node: GraphNodeRef): string => node.symbol_id ?? node.file;

function NodeButton({ node, onPick }: { node: GraphNodeRef; onPick(node: GraphNodeRef): void }) {
  return (
    <button type="button" className="ghost cg-link" onClick={() => onPick(node)}>
      <span className="cg-row-name">{node.name}</span>
      <span className="cg-row-path muted">{t.location(node.file, node.line)}</span>
    </button>
  );
}

export function ImpactMode({ impact, selection, latest, onReload, onChanges, onTarget, onPick }: {
  impact: Slot<CodegraphImpactResult>;
  selection?: GraphSelection;
  latest?: number;
  onReload(): void;
  onChanges(): void;
  onTarget(target: string): void;
  onPick(node: GraphNodeRef): void;
}) {
  const [open, setOpen] = useState<string>();
  const data = impact.data;
  const groups = data && groupImpact(data);
  return (
    <div className="cg-pane">
      <div className="cg-actions">
        <button type="button" onClick={onChanges}>{t.fromChanges}</button>
        {selection ? <button type="button" onClick={() => onTarget(selection.target)}>{t.fromSelection(selection.name)}</button> : null}
      </div>
      <StaleNotice shown={data?.snapshot} latest={latest} onReload={onReload} />
      <SlotError slot={impact} onRetry={onReload} />
      {impact.loading ? <p className="muted">{vi.common.loading}</p> : null}
      {!data && !impact.loading && !impact.error ? <p className="empty-state">{t.impactEmpty}</p> : null}
      {data && data.changed.length === 0 ? <p className="empty-state">{t.noChanges}</p> : null}
      {data?.truncated ? <p className="cg-note">{t.impactTruncated(data.items.length, data.total)}</p> : null}
      {data && data.changed.length > 0 ? (
        <section>
          <h4>{t.counted(t.impactGroups.changed, data.changed.length)}</h4>
          <ul className="cg-edges">
            {data.changed.map((node) => (
              <li key={keyOf(node)}><NodeButton node={node} onPick={onPick} /></li>
            ))}
          </ul>
        </section>
      ) : null}
      {data && data.changed.length > 0 && groups
        ? (["direct", "indirect", "tests"] as const).map((group) => (
            <section key={group}>
              <h4>{t.counted(t.impactGroups[group], groups[group].length)}</h4>
              {/* A cut list can hold nothing of a group that does have entries. */}
              {groups[group].length === 0 ? <p className="muted">{data.truncated ? t.cutOff : t.none}</p> : null}
              <ul className="cg-edges">
                {groups[group].map((item) => {
                  const key = keyOf(item.node);
                  return (
                    <li key={key}>
                      <NodeButton node={item.node} onPick={onPick} />
                      <div className="cg-actions">
                        {item.certain ? null : <span className="cg-badge cg-warn">{t.ambiguous}</span>}
                        <button type="button" className="ghost cg-where" aria-expanded={open === key} onClick={() => setOpen(open === key ? undefined : key)}>
                          {t.proof}
                        </button>
                      </div>
                      {open === key ? (
                        <ol className="cg-proof">
                          {item.path.map((node, index) => (
                            <li key={index}><NodeButton node={node} onPick={onPick} /></li>
                          ))}
                        </ol>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            </section>
          ))
        : null}
    </div>
  );
}

import { useEffect, useState } from "react";
import type { UsageGroup, UsageGroupBy } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useHostStore } from "../../state/hostStore";

const RANGES = [7, 30, 90] as const;
const GROUPS: { key: UsageGroupBy; label: string }[] = [
  { key: "day", label: vi.usage.day },
  { key: "provider", label: vi.usage.provider },
  { key: "model", label: vi.usage.model },
];

function totalTokens(group: UsageGroup): number {
  return (
    Number(group.input_tokens) +
    Number(group.output_tokens) +
    Number(group.reasoning_tokens) +
    Number(group.cache_tokens)
  );
}

function formatNumber(value: number): string {
  return value.toLocaleString("vi-VN");
}

export function UsageView() {
  const usageRevision = useHostStore((state) => state.usageRevision);
  const [groupBy, setGroupBy] = useState<UsageGroupBy>("day");
  const [days, setDays] = useState<(typeof RANGES)[number]>(7);
  const [groups, setGroups] = useState<UsageGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setLoading(true);
    setError(null);
    const to = Date.now();
    const from = to - days * 24 * 60 * 60 * 1000;
    try {
      void activeHost()
        .call("usage/summary", { from, to, group_by: groupBy })
        .then((result) => {
          if (!live) return;
          setGroups(result.groups);
          setLoading(false);
        })
        .catch(() => {
          if (!live) return;
          setError(vi.usage.loadFailed);
          setLoading(false);
        });
    } catch {
      setError(vi.usage.loadFailed);
      setLoading(false);
    }
    return () => {
      live = false;
    };
  }, [groupBy, days, usageRevision]);

  const max = Math.max(1, ...groups.map(totalTokens));

  return (
    <section className="usage-view" aria-label={vi.usage.title} data-testid="usage-view">
      <div className="usage-controls">
        <div className="segmented" role="group" aria-label={vi.usage.groupBy}>
          {GROUPS.map((group) => (
            <button
              key={group.key}
              type="button"
              className={`ghost small${groupBy === group.key ? " is-active" : ""}`}
              aria-pressed={groupBy === group.key}
              onClick={() => setGroupBy(group.key)}
            >
              {group.label}
            </button>
          ))}
        </div>
        <div className="segmented" role="group" aria-label={vi.usage.rangeLabel}>
          {RANGES.map((range) => (
            <button
              key={range}
              type="button"
              className={`ghost small${days === range ? " is-active" : ""}`}
              aria-pressed={days === range}
              onClick={() => setDays(range)}
            >
              {vi.usage.range(range)}
            </button>
          ))}
        </div>
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      {loading ? <p className="muted">{vi.usage.loading}</p> : null}
      {!loading && groups.length === 0 ? (
        <p className="empty-state">{vi.usage.empty}</p>
      ) : (
        <>
          <table className="usage-table" data-testid="usage-table">
            <thead>
              <tr>
                <th scope="col">{vi.usage.key}</th>
                <th scope="col">{vi.usage.input}</th>
                <th scope="col">{vi.usage.output}</th>
                <th scope="col">{vi.usage.reasoning}</th>
                <th scope="col">{vi.usage.cache}</th>
                <th scope="col">{vi.usage.calls}</th>
                <th scope="col">{vi.usage.total}</th>
              </tr>
            </thead>
            <tbody>
              {groups.map((group) => {
                const total = totalTokens(group);
                return (
                  <tr key={group.key} data-testid="usage-row" data-key={group.key}>
                    <th scope="row">{group.key}</th>
                    <td>{formatNumber(Number(group.input_tokens))}</td>
                    <td>{formatNumber(Number(group.output_tokens))}</td>
                    <td>{formatNumber(Number(group.reasoning_tokens))}</td>
                    <td>{formatNumber(Number(group.cache_tokens))}</td>
                    <td>{formatNumber(Number(group.calls))}</td>
                    <td className="usage-total">
                      <span>{formatNumber(total)}</span>
                      <span
                        className="usage-bar"
                        role="img"
                        aria-label={vi.usage.barLabel(group.key, total)}
                      >
                        <span style={{ width: `${Math.round((total / max) * 100)}%` }} />
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </>
      )}
    </section>
  );
}

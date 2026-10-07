import { compact } from "../../../lib/format";
import { MetricCard, ReadingValue, Section } from "../../../shared/ui";
import type { AgentUsage } from "../../../shared/types/agent";
import { formatDuration, tokenReading } from "../format";

export function UsageView({ usage }: { usage: AgentUsage }) {
  const { totals } = usage;
  return (
    <div className="flex flex-col gap-3">
      <div className="grid grid-cols-2 gap-1.5 md:grid-cols-3 xl:grid-cols-4">
        <MetricCard
          label="Input"
          value={<ReadingValue value={tokenReading(totals.input, "input tokens not reported")} render={compact} />}
        />
        <MetricCard
          label="Output"
          value={<ReadingValue value={tokenReading(totals.output, "output tokens not reported")} render={compact} />}
        />
        <MetricCard
          label="Cache read"
          value={<ReadingValue value={tokenReading(totals.cacheRead, "cache tokens not reported")} render={compact} />}
        />
        <MetricCard
          label="Total"
          value={<ReadingValue value={tokenReading(totals.total, "no usage recorded")} render={compact} />}
        />
        <MetricCard
          label="Cost"
          value={
            <ReadingValue
              value={tokenReading(totals.costUsd, "no priced usage recorded")}
              render={(value) => `$${value.toFixed(2)}`}
            />
          }
        />
        <MetricCard
          label="Requests"
          value={<ReadingValue value={tokenReading(usage.requests, "request count not reported")} render={(value) => String(value)} />}
        />
        <MetricCard
          label="Failures"
          value={<ReadingValue value={tokenReading(usage.failures, "failure count not reported")} render={(value) => String(value)} />}
        />
        <MetricCard
          label="Last turn"
          value={usage.lastTurnAt != null ? `-${formatDuration(Date.now() - usage.lastTurnAt)}` : "never"}
        />
      </div>

      <Section title="By model">
        {usage.byModel.length === 0 ? (
          <div className="text-[11.5px] text-muted">No model usage recorded.</div>
        ) : (
          <div className="flex flex-col gap-0.5">
            {usage.byModel.map((entry) => (
              <div key={entry.model} className="flex items-center gap-2 rounded px-2 py-1 hover:bg-surface-2">
                <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-text">{entry.model}</span>
                <span className="shrink-0 font-mono text-[10.5px] text-muted">{compact(entry.totals.total)} tokens</span>
                <span className="shrink-0 font-mono text-[10.5px] text-subtle">
                  {entry.totals.costUsd != null ? `$${entry.totals.costUsd.toFixed(2)}` : "cost unknown"}
                </span>
              </div>
            ))}
          </div>
        )}
      </Section>

      <Section title="By tool">
        {usage.byTool.length === 0 ? (
          <div className="text-[11.5px] text-muted">No tool usage recorded.</div>
        ) : (
          <div className="flex flex-col gap-0.5">
            {usage.byTool.map((entry) => (
              <div key={entry.tool} className="flex items-center gap-2 rounded px-2 py-1 hover:bg-surface-2">
                <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-text">{entry.tool}</span>
                <span className="shrink-0 font-mono text-[10.5px] text-muted">{entry.calls} calls</span>
                <span className="shrink-0 font-mono text-[10.5px] text-subtle">
                  {entry.durationMs != null ? formatDuration(entry.durationMs) : "duration unknown"}
                </span>
              </div>
            ))}
          </div>
        )}
      </Section>
    </div>
  );
}

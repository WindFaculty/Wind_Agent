import { compact } from "../../../lib/format";
import { Badge, Icon, MetricCard, ReadingValue, StatusDot } from "../../../shared/ui";
import type { AgentSessionDetail } from "../../../shared/types/agent";
import { formatDuration, runtimeTone, tokenReading } from "../format";

/**
 * Session header (section 10). Every metric that the backend can fail to
 * produce goes through `ReadingValue`: unknown renders its reason, never `0`.
 */
export function SessionHeader({ session }: { session: AgentSessionDetail }) {
  const { tokens } = session;
  return (
    <header className="flex shrink-0 flex-col gap-2 border-b border-line bg-surface-1 px-3.5 py-2.5">
      <div className="flex items-center gap-2">
        <StatusDot tone={runtimeTone(session.runtimeState)} pulse={session.runtimeState === "RUNNING"} />
        <h1 className="min-w-0 flex-1 truncate text-[14px] font-semibold text-heading">{session.title}</h1>
        <Badge tone={runtimeTone(session.runtimeState)}>{session.runtimeState}</Badge>
        <span className="shrink-0 font-mono text-[10px] text-subtle" title={session.id}>
          {session.id}
        </span>
      </div>
      <div className="flex items-center gap-2 text-[11px] text-muted">
        <Icon name="server" size={11} className="shrink-0" />
        <span className="shrink-0 font-mono">{session.model ?? "model unknown"}</span>
        {session.workspaceRoot ? (
          <span className="min-w-0 truncate font-mono text-subtle">· {session.workspaceRoot}</span>
        ) : null}
        <span className="ml-auto shrink-0">{session.turnCount} turns</span>
      </div>
      <div data-testid="session-metrics" className="grid grid-cols-3 gap-1.5 xl:grid-cols-6">
        <MetricCard
          label="Elapsed"
          value={
            <ReadingValue
              value={tokenReading(session.elapsedMs, "elapsed time not recorded for this session")}
              render={(value) => formatDuration(value)}
            />
          }
        />
        <MetricCard
          label="Input"
          value={
            <ReadingValue
              value={tokenReading(tokens.input, "input tokens not reported")}
              render={(value) => compact(value)}
            />
          }
        />
        <MetricCard
          label="Output"
          value={
            <ReadingValue
              value={tokenReading(tokens.output, "output tokens not reported")}
              render={(value) => compact(value)}
            />
          }
        />
        <MetricCard
          label="Cache"
          value={
            <ReadingValue
              value={tokenReading(tokens.cacheRead, "cache tokens not reported")}
              render={(value) => compact(value)}
            />
          }
          sub={tokens.cacheWrite != null ? `write ${compact(tokens.cacheWrite)}` : "write unknown"}
        />
        <MetricCard
          label="Total"
          value={
            <ReadingValue
              value={tokenReading(tokens.total, "no usage recorded for this session")}
              render={(value) => compact(value)}
            />
          }
        />
        <MetricCard
          label="Cost"
          value={
            <ReadingValue
              value={tokenReading(tokens.costUsd, "no priced usage recorded for this session")}
              render={(value) => `$${value.toFixed(2)}`}
            />
          }
        />
      </div>
    </header>
  );
}

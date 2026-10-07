import { Badge, EmptyState, StatusDot } from "../../../shared/ui";
import type { ToolInvocation } from "../../../shared/types/agent";
import { formatDuration, relativeAgeMs } from "../format";

export function ToolList({ tools }: { tools: ToolInvocation[] }) {
  if (tools.length === 0) {
    return <EmptyState icon="terminal" title="No tool calls" description="Tool invocations for this session appear here as the agent works." />;
  }
  return (
    <div className="flex flex-col gap-1">
      {tools.map((tool) => (
        <div key={tool.id} className="flex items-center gap-2 rounded-md border border-line bg-surface-1 px-2.5 py-1.5">
          <StatusDot
            tone={tool.ok === true ? "ok" : tool.ok === false ? "bad" : "warn"}
            pulse={tool.ok === null}
            title={tool.ok === null ? "running" : tool.ok ? "ok" : "failed"}
          />
          <span className="shrink-0 font-mono text-[11px] text-text">{tool.tool}</span>
          <span className="min-w-0 flex-1 truncate text-[11.5px] text-muted">{tool.summary}</span>
          {tool.risk ? (
            <Badge tone={tool.risk === "high" ? "bad" : tool.risk === "medium" ? "warn" : "neutral"}>{tool.risk}</Badge>
          ) : null}
          {tool.approvedBy ? <span className="shrink-0 font-mono text-[9.5px] text-subtle">approved: {tool.approvedBy}</span> : null}
          <span className="shrink-0 font-mono text-[9.5px] text-subtle">{relativeAgeMs(tool.startedAt)}</span>
          {tool.endedAt != null ? (
            <span className="shrink-0 font-mono text-[9.5px] text-subtle">{formatDuration(tool.endedAt - tool.startedAt)}</span>
          ) : null}
        </div>
      ))}
    </div>
  );
}

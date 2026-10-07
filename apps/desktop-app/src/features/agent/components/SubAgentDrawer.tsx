import { compact } from "../../../lib/format";
import { AsyncBoundary, Badge, Drawer, Icon, KV, ReadingValue, Section, Skeleton } from "../../../shared/ui";
import type { SubAgentDetail, SubAgentNode } from "../../../shared/types/agent";
import { useAgentSubagent } from "../api";
import { formatDuration, relativeAgeMs, runtimeTone, tokenReading } from "../format";
import { LogList } from "./LogList";
import { MessageList } from "./MessageList";
import { TodoList } from "./TodoList";
import { ToolList } from "./ToolList";

/** Sub-agent inspector: a drawer, never a page (section 10). */
export function SubAgentDrawer({
  sessionId,
  subagent,
  onClose,
}: {
  sessionId: string | undefined;
  subagent: SubAgentNode | null;
  onClose: () => void;
}) {
  const query = useAgentSubagent(sessionId, subagent?.id);
  return (
    <Drawer open={Boolean(subagent)} onClose={onClose} title={subagent?.name ?? "Sub-agent"} size={560}>
      <AsyncBoundary
        query={query}
        skeleton={<Skeleton variant="card" count={3} />}
        errorTitle="Sub-agent unavailable"
      >
        {(detail) => <SubAgentDetailView detail={detail} />}
      </AsyncBoundary>
    </Drawer>
  );
}

function SubAgentDetailView({ detail }: { detail: SubAgentDetail }) {
  const { tokens } = detail;
  return (
    <div className="flex flex-col gap-4">
      <KV
        rows={[
          { label: "Status", value: <Badge tone={runtimeTone(detail.state)}>{detail.state}</Badge> },
          { label: "Role", value: detail.role, mono: true },
          { label: "Model", value: detail.model ?? "model unknown", mono: true },
          { label: "Task", value: detail.task },
          { label: "Tool", value: detail.currentTool ?? "idle", mono: true },
          {
            label: "Tokens",
            value: (
              <ReadingValue
                value={tokenReading(tokens.total, "no usage recorded for this sub-agent")}
                render={(value) => compact(value)}
              />
            ),
          },
          { label: "Cost", value: tokens.costUsd != null ? `$${tokens.costUsd.toFixed(2)}` : "unknown" },
          { label: "Started", value: relativeAgeMs(detail.startedAt) },
          { label: "Ended", value: detail.endedAt != null ? relativeAgeMs(detail.endedAt) : "running" },
        ]}
      />

      <Section title={`Chat history (${detail.messages.length})`}>
        {detail.messages.length === 0 ? (
          <div className="text-[11.5px] text-muted">No messages recorded for this sub-agent.</div>
        ) : (
          <div className="max-h-80 overflow-y-auto rounded-md border border-line">
            <MessageList sessionId={detail.sessionId} messages={detail.messages} streaming={{}} />
          </div>
        )}
      </Section>

      <Section title={`Tools (${detail.tools.length})`}>
        <ToolList tools={detail.tools} />
      </Section>

      <Section title={`Todos (${detail.todos.length})`}>
        <TodoList todos={detail.todos} />
      </Section>

      <Section title={`Logs (${detail.logs.length})`}>
        <LogList logs={detail.logs} />
      </Section>

      <div className="flex items-center gap-1.5 text-[10.5px] text-subtle">
        <Icon name="clock" size={11} />
        Worked for {formatDuration(detail.endedAt != null ? detail.endedAt - detail.startedAt : null)}
      </div>
    </div>
  );
}

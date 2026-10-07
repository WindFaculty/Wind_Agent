import { compact } from "../../../lib/format";
import { EmptyState } from "../../../shared/ui";
import type { DesktopEvent, DesktopEventPayloads } from "../../../shared/types/events";
import { formatClock } from "../format";

type P<K extends keyof DesktopEventPayloads> = DesktopEventPayloads[K];

/** One-line summary per event; used by the Events tab of the bottom panel. */
export function eventSummary(event: DesktopEvent): string {
  switch (event.name) {
    case "agent.message.delta": {
      const payload = event.payload as P<"agent.message.delta">;
      return `${payload.messageId} +${payload.delta.length} chars`;
    }
    case "agent.message.completed": {
      const payload = event.payload as P<"agent.message.completed">;
      return `message ${payload.message.id} final`;
    }
    case "agent.tool.started":
    case "agent.tool.completed": {
      const payload = event.payload as P<"agent.tool.completed">;
      return `${payload.tool.tool} · ${payload.tool.summary}`;
    }
    case "agent.todo.updated": {
      const payload = event.payload as P<"agent.todo.updated">;
      return `${payload.todos.length} todos`;
    }
    case "agent.subagent.started": {
      const payload = event.payload as P<"agent.subagent.started">;
      return `${payload.subagent.name} started`;
    }
    case "agent.subagent.completed": {
      const payload = event.payload as P<"agent.subagent.completed">;
      return `${payload.subagentId} → ${payload.state}`;
    }
    case "agent.usage.updated": {
      const payload = event.payload as P<"agent.usage.updated">;
      return `total ${compact(payload.usage.totals.total)} tokens`;
    }
    case "agent.log.appended": {
      const payload = event.payload as P<"agent.log.appended">;
      return payload.entry.message;
    }
    case "agent.turn.started": {
      const payload = event.payload as P<"agent.turn.started">;
      return `turn ${payload.turnId}`;
    }
    default:
      return event.name;
  }
}

export function EventFeed({ events }: { events: DesktopEvent[] }) {
  if (events.length === 0) {
    return (
      <EmptyState icon="activity" title="No live events yet" description="Streaming events for this session appear here as they arrive." />
    );
  }
  return (
    <div className="flex flex-col font-mono text-[11px]">
      {events.map((event) => (
        <div key={`${event.seq}-${event.name}`} className="flex items-center gap-2 border-b border-line/50 px-1 py-1 last:border-b-0">
          <span className="shrink-0 text-subtle">{formatClock(event.at)}</span>
          <span className="shrink-0 text-accent">{event.name}</span>
          <span className="min-w-0 flex-1 truncate text-muted">{eventSummary(event)}</span>
        </div>
      ))}
    </div>
  );
}

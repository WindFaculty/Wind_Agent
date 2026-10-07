import { useState } from "react";
import { AsyncBoundary, EmptyState, Skeleton, Tabs, type TabItem } from "../../../shared/ui";
import type { ToolInvocation } from "../../../shared/types/agent";
import { useAgentLogs, useAgentTodos, useAgentTools, useAgentUsage } from "../api";
import type { AgentLiveState } from "../state";
import { EventFeed } from "./EventFeed";
import { LogList } from "./LogList";
import { TodoList } from "./TodoList";
import { ToolList } from "./ToolList";
import { UsageView } from "./UsageView";

function mergeTools(base: ToolInvocation[], live: Record<string, ToolInvocation>): ToolInvocation[] {
  const map = new Map(base.map((tool) => [tool.id, tool]));
  for (const [id, tool] of Object.entries(live)) map.set(id, tool);
  return [...map.values()].sort((a, b) => b.startedAt - a.startedAt);
}

const TAB_IDS = ["todo", "tools", "logs", "usage", "events"] as const;
type TabId = (typeof TAB_IDS)[number];

/** Fixed-height observability panel with internal scroll (section 10). */
export function ObservabilityPanel({ sessionId, live }: { sessionId: string | undefined; live: AgentLiveState }) {
  const [tab, setTab] = useState<TabId>("todo");
  const todosQuery = useAgentTodos(sessionId);
  const toolsQuery = useAgentTools(sessionId);
  const logsQuery = useAgentLogs(sessionId);
  const usageQuery = useAgentUsage(sessionId);

  if (!sessionId) {
    return (
      <section className="flex h-[220px] shrink-0 items-center justify-center border-t border-line bg-surface-1 p-4">
        <EmptyState icon="gauge" title="No session selected" description="Todos, tools, logs, usage and live events for the active session appear here." />
      </section>
    );
  }

  const todos = live.todos ?? todosQuery.data ?? [];
  const tools = mergeTools(toolsQuery.data ?? [], live.tools);

  const items: TabItem[] = [
    { id: "todo", label: "Todo", icon: "check-circle", badge: todosQuery.data ? todos.length : undefined },
    { id: "tools", label: "Tools", icon: "terminal", badge: toolsQuery.data ? tools.length : undefined },
    { id: "logs", label: "Logs", icon: "list", badge: logsQuery.data ? logsQuery.data.length : undefined },
    { id: "usage", label: "Usage", icon: "gauge", badge: usageQuery.data?.requests ?? undefined },
    { id: "events", label: "Events", icon: "activity", badge: live.events.length || undefined },
  ];

  return (
    <section className="flex h-[220px] shrink-0 flex-col border-t border-line bg-surface-1">
      <div className="shrink-0 px-3">
        <Tabs items={items} value={tab} onValueChange={(id) => setTab(id as TabId)} />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-2">
        {tab === "todo" ? (
          <AsyncBoundary query={todosQuery} skeleton={<Skeleton count={3} />}>
            {(data) => <TodoList todos={live.todos ?? data} />}
          </AsyncBoundary>
        ) : null}
        {tab === "tools" ? (
          <AsyncBoundary query={toolsQuery} skeleton={<Skeleton count={3} />}>
            {(data) => <ToolList tools={mergeTools(data, live.tools)} />}
          </AsyncBoundary>
        ) : null}
        {tab === "logs" ? (
          <AsyncBoundary query={logsQuery} skeleton={<Skeleton count={3} />}>
            {(data) => <LogList logs={data} />}
          </AsyncBoundary>
        ) : null}
        {tab === "usage" ? (
          <AsyncBoundary query={usageQuery} skeleton={<Skeleton count={3} />}>
            {(usage) => <UsageView usage={usage} />}
          </AsyncBoundary>
        ) : null}
        {tab === "events" ? <EventFeed events={live.events} /> : null}
      </div>
    </section>
  );
}

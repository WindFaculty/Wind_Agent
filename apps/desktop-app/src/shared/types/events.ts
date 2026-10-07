/**
 * Typed event contract (`wind_agent_v1.md` section 7).
 *
 * COMMAND is request → result. EVENT is backend → continuous frontend update.
 * Foundation defines the names and payloads; producers arrive with each
 * backend branch. The mock transport emits these today.
 */
import type { AgentRuntimeState, AgentSessionSummary, AgentUsage, AgentMessage, LogEntry, SubAgentNode, TodoItem, ToolInvocation } from "./agent";
import type { DecisionMetrics, DecisionRecord, LocalRuntimeInfo } from "./localDecision";
import type { ProviderHealthEntry, RouterMetrics, RouterRequestSummary } from "./router";

export interface DesktopEventPayloads {
  "agent.session.created": { session: AgentSessionSummary };
  "agent.turn.started": { sessionId: string; turnId: string; at: number };
  "agent.message.delta": {
    sessionId: string;
    messageId: string;
    role: AgentMessage["role"];
    /** Incremental text; append to `messageId`. */
    delta: string;
    at: number;
  };
  "agent.message.completed": { sessionId: string; message: AgentMessage };
  "agent.tool.started": { sessionId: string; tool: ToolInvocation };
  "agent.tool.completed": { sessionId: string; tool: ToolInvocation };
  "agent.todo.updated": { sessionId: string; todos: TodoItem[] };
  "agent.subagent.started": { sessionId: string; subagent: SubAgentNode };
  "agent.subagent.completed": {
    sessionId: string;
    subagentId: string;
    state: AgentRuntimeState;
    tokens: SubAgentNode["tokens"] | null;
  };
  "agent.usage.updated": { sessionId: string; usage: AgentUsage };
  "agent.log.appended": { sessionId: string; entry: LogEntry };

  "router.request.started": { request: RouterRequestSummary };
  "router.request.completed": { request: RouterRequestSummary };
  "router.request.failed": { request: RouterRequestSummary };
  "router.provider.health_changed": { provider: ProviderHealthEntry };
  "router.usage.updated": { metrics: RouterMetrics };

  "decision.request": { record: DecisionRecord };
  "decision.result": { record: DecisionRecord };
  "decision.fallback": { record: DecisionRecord };
  "decision.runtime.updated": { runtime: LocalRuntimeInfo };
  "decision.performance.updated": { metrics: DecisionMetrics };

  "app.host.health": { status: "online" | "offline"; pipe: string; at: number };
}

export type DesktopEventName = keyof DesktopEventPayloads;

export interface DesktopEvent<K extends DesktopEventName = DesktopEventName> {
  name: K;
  /** Monotonic per-transport sequence, used to drop duplicates on reconnect. */
  seq: number;
  at: number;
  payload: DesktopEventPayloads[K];
}

export type DesktopEventHandler<K extends DesktopEventName> = (event: DesktopEvent<K>) => void;

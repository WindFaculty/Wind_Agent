import type { QueryClient } from "@tanstack/react-query";
import { useDesktopCommand, useDesktopQuery } from "../../shared/ipc/client";

/** How many messages the chat requests per page. */
export const MESSAGE_LIMIT = 200;
/** How many log lines the observability panel requests. */
export const LOG_LIMIT = 200;

export type AgentQueryCommand =
  | "agent_sessions_list"
  | "agent_session_get"
  | "agent_messages_list"
  | "agent_subagents_list"
  | "agent_subagent_get"
  | "agent_todos_list"
  | "agent_tools_list"
  | "agent_logs_list"
  | "agent_usage_get"
  | "agent_events_poll";

export const SESSION_QUERY_COMMANDS: readonly AgentQueryCommand[] = [
  "agent_sessions_list",
  "agent_session_get",
  "agent_messages_list",
  "agent_subagents_list",
  "agent_todos_list",
  "agent_tools_list",
  "agent_logs_list",
  "agent_usage_get",
];

/** Invalidate by command prefix; the transport revision and args stay folded in. */
export function invalidateAgent(client: QueryClient, commands: readonly AgentQueryCommand[]): void {
  for (const command of commands) {
    void client.invalidateQueries({ queryKey: [command] });
  }
}

export function useAgentSessions() {
  return useDesktopQuery("agent_sessions_list", undefined);
}

export function useAgentSession(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_session_get",
    { query: { sessionId: sessionId ?? "" } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentMessages(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_messages_list",
    { query: { sessionId: sessionId ?? "", limit: MESSAGE_LIMIT } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentSubagents(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_subagents_list",
    { query: { sessionId: sessionId ?? "" } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentSubagent(sessionId: string | undefined, subagentId: string | null | undefined) {
  return useDesktopQuery(
    "agent_subagent_get",
    { query: { sessionId: sessionId ?? "", subagentId: subagentId ?? "" } },
    { enabled: Boolean(sessionId && subagentId) },
  );
}

export function useAgentTodos(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_todos_list",
    { query: { sessionId: sessionId ?? "" } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentTools(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_tools_list",
    { query: { sessionId: sessionId ?? "" } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentLogs(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_logs_list",
    { query: { sessionId: sessionId ?? "", limit: LOG_LIMIT } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentUsage(sessionId: string | undefined) {
  return useDesktopQuery(
    "agent_usage_get",
    { query: { sessionId: sessionId ?? "" } },
    { enabled: Boolean(sessionId) },
  );
}

export function useAgentEventsPoll(sessionId: string | undefined, afterSeq?: number) {
  return useDesktopQuery(
    "agent_events_poll",
    { query: { sessionId: sessionId ?? "", afterSeq } },
    { enabled: Boolean(sessionId) },
  );
}

export function useCreateAgentSession() {
  return useDesktopCommand("agent_session_create");
}

export function useSendAgentMessage() {
  return useDesktopCommand("agent_message_send");
}

export function useCancelAgentTurn() {
  return useDesktopCommand("agent_turn_cancel");
}

export function useDeleteAgentSession() {
  return useDesktopCommand("agent_session_delete");
}

import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useReducer, useRef } from "react";
import { useDesktopEvents } from "../../shared/ipc/client";
import type { AgentMessage, TodoItem, ToolInvocation } from "../../shared/types/agent";
import type { DesktopEvent, DesktopEventPayloads } from "../../shared/types/events";
import { invalidateAgent, SESSION_QUERY_COMMANDS } from "./api";

/** The agent event names the workspace overlays live. */
export const AGENT_LIVE_EVENTS = [
  "agent.turn.started",
  "agent.message.delta",
  "agent.message.completed",
  "agent.tool.started",
  "agent.tool.completed",
  "agent.todo.updated",
  "agent.subagent.started",
  "agent.subagent.completed",
  "agent.usage.updated",
  "agent.log.appended",
] as const;

export interface StreamingMessage {
  id: string;
  role: AgentMessage["role"];
  at: number;
  text: string;
}

export interface AgentLiveState {
  /** Deltas not yet superseded by a completed message, keyed by message id. */
  streaming: Record<string, StreamingMessage>;
  /** Latest live state of each tool invocation seen on the wire. */
  tools: Record<string, ToolInvocation>;
  /** Last todo snapshot pushed by the agent; null until it publishes one. */
  todos: TodoItem[] | null;
  /** Newest-first live event feed for the Events tab. */
  events: DesktopEvent[];
}

const EVENT_FEED_CAP = 200;

const EMPTY_STATE: AgentLiveState = { streaming: {}, tools: {}, todos: null, events: [] };

type LiveAction = { type: "event"; event: DesktopEvent } | { type: "reset" };

function reducer(state: AgentLiveState, action: LiveAction): AgentLiveState {
  if (action.type === "reset") return EMPTY_STATE;
  const { event } = action;
  const events = [event, ...state.events].slice(0, EVENT_FEED_CAP);

  switch (event.name) {
    case "agent.message.delta": {
      const payload = event.payload as DesktopEventPayloads["agent.message.delta"];
      const previous = state.streaming[payload.messageId];
      return {
        ...state,
        events,
        streaming: {
          ...state.streaming,
          [payload.messageId]: {
            id: payload.messageId,
            role: payload.role,
            at: previous?.at ?? payload.at,
            text: `${previous?.text ?? ""}${payload.delta}`,
          },
        },
      };
    }
    case "agent.message.completed": {
      const payload = event.payload as DesktopEventPayloads["agent.message.completed"];
      const streaming = { ...state.streaming };
      delete streaming[payload.message.id];
      return { ...state, events, streaming };
    }
    case "agent.tool.started":
    case "agent.tool.completed": {
      const payload = event.payload as DesktopEventPayloads["agent.tool.completed"];
      return { ...state, events, tools: { ...state.tools, [payload.tool.id]: payload.tool } };
    }
    case "agent.todo.updated": {
      const payload = event.payload as DesktopEventPayloads["agent.todo.updated"];
      return { ...state, events, todos: payload.todos };
    }
    default:
      return { ...state, events };
  }
}

/**
 * Subscribes to the agent event plane for one session. Deltas feed the chat
 * overlay; the rest feed the Events tab. Queries are refetched at the points
 * where the server state is known to have changed (turn completion, usage),
 * keeping the fetched page and the live overlay from drifting apart.
 */
export function useAgentLiveStream(sessionId: string | undefined): AgentLiveState {
  const [state, dispatch] = useReducer(reducer, undefined, () => EMPTY_STATE);
  const client = useQueryClient();
  const sessionRef = useRef(sessionId);
  sessionRef.current = sessionId;

  useDesktopEvents(AGENT_LIVE_EVENTS, (event) => {
    const active = sessionRef.current;
    if (!active || event.payload.sessionId !== active) return;
    dispatch({ type: "event", event });

    if (event.name === "agent.message.completed") {
      invalidateAgent(client, SESSION_QUERY_COMMANDS);
    } else if (event.name === "agent.usage.updated") {
      invalidateAgent(client, ["agent_usage_get", "agent_session_get", "agent_sessions_list"]);
    } else if (event.name === "agent.tool.completed") {
      invalidateAgent(client, ["agent_tools_list"]);
    } else if (event.name === "agent.todo.updated") {
      invalidateAgent(client, ["agent_todos_list"]);
    } else if (event.name === "agent.subagent.started" || event.name === "agent.subagent.completed") {
      invalidateAgent(client, ["agent_subagents_list"]);
    } else if (event.name === "agent.log.appended") {
      invalidateAgent(client, ["agent_logs_list"]);
    }
  });

  useEffect(() => {
    dispatch({ type: "reset" });
  }, [sessionId]);

  return state;
}

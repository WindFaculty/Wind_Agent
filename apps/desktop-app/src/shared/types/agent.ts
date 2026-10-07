import type { PageInfo } from "./common";

/** `features/agent` domain contract. Backend branch: `desktop/01-agent-runtime`. */

export type AgentRuntimeState =
  | "INITIAL"
  | "RUNNING"
  | "WAITING"
  | "PAUSED"
  | "COMPLETED"
  | "FAILED"
  | "CANCELLED"
  | "OFFLINE";

export interface TokenTotals {
  input: number | null;
  output: number | null;
  cacheRead: number | null;
  cacheWrite: number | null;
  total: number | null;
  /** Null when no priced usage is recorded; never `0` for "unknown". */
  costUsd: number | null;
}

export interface AgentSessionSummary {
  id: string;
  title: string;
  model: string | null;
  runtimeState: AgentRuntimeState;
  createdAt: number;
  updatedAt: number;
  turnCount: number;
  tokens: TokenTotals;
  activeSubagents: number;
  lastMessagePreview: string | null;
}

export interface AgentSessionDetail extends AgentSessionSummary {
  workspaceRoot: string | null;
  parentTaskId: string | null;
  elapsedMs: number | null;
  cancellable: boolean;
}

export type ChatAttachmentKind = "file" | "image" | "other";

export interface ChatAttachment {
  id: string;
  name: string;
  kind: ChatAttachmentKind;
  sizeBytes: number | null;
}

export type MessagePart =
  | { kind: "text"; text: string }
  | { kind: "thinking"; text: string }
  | {
      kind: "tool_call";
      callId: string;
      tool: string;
      summary: string;
      risk?: "low" | "medium" | "high";
    }
  | {
      kind: "tool_result";
      callId: string;
      tool: string;
      ok: boolean;
      summary: string;
      durationMs?: number | null;
    }
  | {
      kind: "approval";
      approvalId: string;
      tool: string;
      reason: string;
      state: "pending" | "approved" | "denied";
    }
  | {
      kind: "subagent";
      subagentId: string;
      name: string;
      role: string;
      state: AgentRuntimeState;
    }
  | { kind: "error"; message: string; code?: string | null };

export type MessageRole = "user" | "assistant" | "system" | "tool";

export interface AgentMessage {
  id: string;
  sessionId: string;
  role: MessageRole;
  at: number;
  /** A streaming message keeps its id and grows; `final` closes it. */
  phase: "streaming" | "final";
  parts: MessagePart[];
  model: string | null;
  tokens: TokenTotals | null;
  attachments: ChatAttachment[];
}

export interface AgentMessagePage {
  messages: AgentMessage[];
  page: PageInfo;
  /** Cursor for `agent_messages_list` (`before`). */
  oldestCursor: string | null;
}

export interface SubAgentNode {
  id: string;
  sessionId: string;
  parentId: string | null;
  name: string;
  role: string;
  model: string | null;
  state: AgentRuntimeState;
  task: string;
  tokens: TokenTotals;
  currentTool: string | null;
  startedAt: number;
  endedAt: number | null;
  children: SubAgentNode[];
}

export interface SubAgentDetail extends SubAgentNode {
  messages: AgentMessage[];
  logs: LogEntry[];
  tools: ToolInvocation[];
  todos: TodoItem[];
}

export type TodoStatus = "pending" | "in_progress" | "completed" | "cancelled";

/** Todos are authored by the agent only; the UI never writes them directly. */
export interface TodoItem {
  id: string;
  sessionId: string;
  text: string;
  status: TodoStatus;
  createdBy: "agent";
  updatedAt: number;
}

export interface ToolInvocation {
  id: string;
  sessionId: string;
  subagentId: string | null;
  tool: string;
  startedAt: number;
  endedAt: number | null;
  ok: boolean | null;
  summary: string;
  risk: "low" | "medium" | "high" | null;
  approvedBy: "policy" | "user" | null;
}

export type LogLevel = "debug" | "info" | "warn" | "error";

export interface LogEntry {
  seq: number;
  sessionId: string;
  at: number;
  level: LogLevel;
  source: string;
  message: string;
}

export interface ModelUsageBreakdown {
  model: string;
  totals: TokenTotals;
}

export interface ToolUsageBreakdown {
  tool: string;
  calls: number;
  durationMs: number | null;
}

export interface AgentUsage {
  sessionId: string;
  totals: TokenTotals;
  byModel: ModelUsageBreakdown[];
  byTool: ToolUsageBreakdown[];
  requests: number | null;
  failures: number | null;
  startedAt: number;
  lastTurnAt: number | null;
}

export interface CreateSessionRequest {
  title?: string;
  model?: string | null;
  workspaceRoot?: string | null;
}

export interface SendMessageRequest {
  sessionId: string;
  text: string;
  attachments?: ChatAttachment[];
}

export interface AgentEventsPollQuery {
  sessionId: string;
  afterSeq?: number;
}

export interface AgentMessagesQuery {
  sessionId: string;
  before?: string | null;
  limit?: number;
}

export interface SessionIdQuery {
  sessionId: string;
}

export interface CancelTurnQuery {
  sessionId: string;
  turnId?: string;
}

export interface SubAgentQuery {
  sessionId: string;
  subagentId: string;
}

export interface LogsQuery {
  sessionId: string;
  afterSeq?: number;
  limit?: number;
}

export interface AgentSessionGetQuery {
  sessionId: string;
}

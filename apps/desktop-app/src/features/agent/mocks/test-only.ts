import { emitMockEvent, registerMockHandler, scenarioList, scheduleMockEvent } from "../../../shared/ipc/mock";
import type { DecideGrantQuery, PendingGrant } from "../../../bindings";
import type {
  AgentMessage,
  AgentMessagePage,
  AgentMessagesQuery,
  AgentSessionDetail,
  AgentSessionGetQuery,
  AgentUsage,
  CancelTurnQuery,
  CreateSessionRequest,
  LogEntry,
  LogsQuery,
  SendMessageRequest,
  SessionIdQuery,
  SubAgentNode,
  SubAgentQuery,
  TodoItem,
  TokenTotals,
  ToolInvocation,
} from "../../../shared/types/agent";
import { AppError } from "../../../shared/types/common";
import { agentFixtures, finalizePendingTurns, nextAgentId, resetAgentFixtures, type PendingTurn } from "./fixtures";

const NULL_TOTALS: TokenTotals = { input: null, output: null, cacheRead: null, cacheWrite: null, total: null, costUsd: null };
const WORKSPACE = String.raw`D:\code_ca_nhan\some-project`;

function flush(): void {
  for (const session of agentFixtures().sessions) finalizePendingTurns(session.id);
}

/** The queue `grants` reports and `decide_grant` drains, one-shot like the host. */
let pendingApprovals: PendingGrant[] = [];

/** The client passes the whole `{ query }` args object through to handlers. */
function unwrap<T>(raw: unknown): T {
  return (raw as { query: T }).query;
}

/**
 * TEST-ONLY mock backend for the agent feature. Owner: desktop/01-agent-runtime.
 *
 * The agent commands are wired to the real host, so no production path may
 * register these handlers: `app/bootstrap/mocks.ts` must not import this file.
 * Only the vitest harness (`src/test/mocks.ts`) and `agent.test.tsx` do, which
 * keeps the canon fixtures available to UI tests without putting them back on
 * the runtime path. Registering resets the fixture store, so tests start from
 * canon every time.
 */
export function registerAgentTestMocks(): void {
  resetAgentFixtures();
  pendingApprovals = [
    { approval_id: "apr_mock_1", operation_id: "op_mock_1", state: "pending" },
  ];

  registerMockHandler("grants", async () => ({
    available: true,
    note: "approval queue reported by the host",
    tool_policy: "read-only=ALLOW mutation=ASK external=ASK",
    pending: pendingApprovals,
  }));

  registerMockHandler("decide_grant", async (query) => {
    const { approvalId, approved } = unwrap<DecideGrantQuery>(query);
    const grant = pendingApprovals.find((row) => row.approval_id === approvalId);
    if (!grant) throw new AppError({ code: "NOT_FOUND", message: "no such pending approval", retryable: false });
    // Mirror the host: a decision is terminal and one-shot.
    pendingApprovals = pendingApprovals.filter((row) => row.approval_id !== approvalId);
    return { decided: approved };
  });

  registerMockHandler("agent_sessions_list", async () => {
    flush();
    return scenarioList([...agentFixtures().sessions].sort((a, b) => b.updatedAt - a.updatedAt));
  });

  registerMockHandler("agent_session_create", async (query) => {
    const request = unwrap<CreateSessionRequest>(query);
    const store = agentFixtures();
    const now = Date.now();
    const id = nextAgentId("sess");
    const detail: AgentSessionDetail = {
      id,
      title: request.title ?? "Untitled session",
      model: request.model ?? "nex-agi/nex-n2.5-mini:free",
      runtimeState: "INITIAL",
      createdAt: now,
      updatedAt: now,
      turnCount: 0,
      tokens: NULL_TOTALS,
      activeSubagents: 0,
      lastMessagePreview: null,
      workspaceRoot: request.workspaceRoot ?? WORKSPACE,
      parentTaskId: null,
      elapsedMs: 0,
      cancellable: false,
    };
    store.sessions.push(detail);
    store.messages[id] = [];
    store.subagents[id] = [];
    store.todos[id] = [];
    store.tools[id] = [];
    store.logs[id] = [];
    store.usage[id] = {
      sessionId: id,
      totals: NULL_TOTALS,
      byModel: [],
      byTool: [],
      requests: null,
      failures: null,
      startedAt: now,
      lastTurnAt: null,
    };
    emitMockEvent("agent.session.created", { session: detail });
    return detail;
  });

  registerMockHandler("agent_session_get", async (query) => {
    const { sessionId } = unwrap<AgentSessionGetQuery>(query);
    flush();
    const session = agentFixtures().sessions.find((item) => item.id === sessionId);
    if (!session) {
      throw new AppError({ code: "NOT_FOUND", message: `session ${sessionId} not found`, retryable: false });
    }
    // A running session's elapsed time is derived, never stored.
    return session.runtimeState === "RUNNING"
      ? { ...session, elapsedMs: Date.now() - session.createdAt }
      : session;
  });

  registerMockHandler("agent_session_delete", async (query) => {
    const { sessionId } = unwrap<SessionIdQuery>(query);
    const store = agentFixtures();
    const before = store.sessions.length;
    store.sessions = store.sessions.filter((item) => item.id !== sessionId);
    delete store.messages[sessionId];
    delete store.subagents[sessionId];
    delete store.todos[sessionId];
    delete store.tools[sessionId];
    delete store.logs[sessionId];
    delete store.usage[sessionId];
    store.pending = store.pending.filter((turn) => turn.sessionId !== sessionId);
    return { deleted: store.sessions.length < before };
  });

  registerMockHandler("agent_messages_list", async (query) => {
    const request = unwrap<AgentMessagesQuery>(query);
    finalizePendingTurns(request.sessionId);
    const messages = scenarioList(agentFixtures().messages[request.sessionId] ?? []);
    return {
      messages,
      page: { total: messages.length, hasMore: false },
      oldestCursor: null,
    } satisfies AgentMessagePage;
  });

  registerMockHandler("agent_message_send", async (query) => {
    const request = unwrap<SendMessageRequest>(query);
    const store = agentFixtures();
    const session = store.sessions.find((item) => item.id === request.sessionId);
    if (!session) {
      throw new AppError({ code: "NOT_FOUND", message: `session ${request.sessionId} not found`, retryable: false });
    }
    const now = Date.now();
    const userMessage: AgentMessage = {
      id: nextAgentId("msg-user"),
      sessionId: session.id,
      role: "user",
      at: now,
      phase: "final",
      parts: [{ kind: "text", text: request.text }],
      model: null,
      tokens: null,
      attachments: request.attachments ?? [],
    };
    store.messages[session.id] = [...(store.messages[session.id] ?? []), userMessage];
    session.updatedAt = now;
    session.runtimeState = "RUNNING";
    session.cancellable = true;
    session.lastMessagePreview = request.text.slice(0, 140);

    const turn = buildTurn(session, now);
    store.pending.push(turn);
    scheduleTurnEvents(turn);
    return { turnId: turn.turnId };
  });

  registerMockHandler("agent_turn_cancel", async (query) => {
    const { sessionId } = unwrap<CancelTurnQuery>(query);
    const store = agentFixtures();
    const before = store.pending.length;
    store.pending = store.pending.filter((turn) => turn.sessionId !== sessionId);
    return { cancelled: store.pending.length < before };
  });

  registerMockHandler("agent_subagents_list", async (query) => {
    const { sessionId } = unwrap<SessionIdQuery>(query);
    flush();
    return scenarioList(agentFixtures().subagents[sessionId] ?? []);
  });

  registerMockHandler("agent_subagent_get", async (query) => {
    const { sessionId, subagentId } = unwrap<SubAgentQuery>(query);
    flush();
    const store = agentFixtures();
    const node = (store.subagents[sessionId] ?? []).find((item) => item.id === subagentId);
    const detail = node ? store.subagentDetails[node.id] : undefined;
    if (!detail) {
      throw new AppError({ code: "NOT_FOUND", message: `sub-agent ${subagentId} not found`, retryable: false });
    }
    return detail;
  });

  registerMockHandler("agent_todos_list", async (query) => {
    const { sessionId } = unwrap<SessionIdQuery>(query);
    finalizePendingTurns(sessionId);
    return scenarioList(agentFixtures().todos[sessionId] ?? []);
  });

  registerMockHandler("agent_tools_list", async (query) => {
    const { sessionId } = unwrap<SessionIdQuery>(query);
    finalizePendingTurns(sessionId);
    return scenarioList(agentFixtures().tools[sessionId] ?? []);
  });

  registerMockHandler("agent_logs_list", async (query) => {
    const request = unwrap<LogsQuery>(query);
    finalizePendingTurns(request.sessionId);
    const logs = agentFixtures().logs[request.sessionId] ?? [];
    const limit = request.limit && request.limit > 0 ? request.limit : 200;
    return scenarioList(logs.slice(-limit));
  });

  registerMockHandler("agent_usage_get", async (query) => {
    const { sessionId } = unwrap<SessionIdQuery>(query);
    finalizePendingTurns(sessionId);
    const store = agentFixtures();
    const usage = store.usage[sessionId];
    if (usage) return usage;
    return {
      sessionId,
      totals: NULL_TOTALS,
      byModel: [],
      byTool: [],
      requests: null,
      failures: null,
      startedAt: Date.now(),
      lastTurnAt: null,
    } satisfies AgentUsage;
  });

  registerMockHandler("agent_events_poll", async () => []);
}

function chunkText(text: string, parts: number): string[] {
  const size = Math.ceil(text.length / parts);
  const chunks: string[] = [];
  for (let index = 0; index < text.length; index += size) {
    chunks.push(text.slice(index, index + size));
  }
  return chunks;
}

function bumpTotals(base: TokenTotals, input: number, output: number, cost: number): TokenTotals {
  return {
    input: base.input == null ? null : base.input + input,
    output: base.output == null ? null : base.output + output,
    cacheRead: base.cacheRead,
    cacheWrite: base.cacheWrite,
    total: base.total == null ? null : base.total + input + output,
    costUsd: base.costUsd == null ? null : base.costUsd + cost,
  };
}

/** Builds the whole streamed turn up front; events and the final read agree. */
function buildTurn(session: AgentSessionDetail, now: number): PendingTurn {
  const store = agentFixtures();
  const text =
    "I re-read the render graph and re-ran the audio stem export. Scene 14 now resolves; I'm waiting on the storyboard agent's notes before rebuilding the shot list.";
  const turnId = nextAgentId("turn");
  const messageId = nextAgentId("msg-live");
  const usageTotals = bumpTotals(session.tokens, 4_200, 900, 0.01);
  const previousUsage = store.usage[session.id];

  const tools: [ToolInvocation, ToolInvocation] = [
    {
      id: nextAgentId("tool-live"),
      sessionId: session.id,
      subagentId: null,
      tool: "project_scan",
      startedAt: now + 2_300,
      endedAt: now + 2_650,
      ok: true,
      summary: "re-check the scene 14 render graph",
      risk: "low",
      approvedBy: "policy",
    },
    {
      id: nextAgentId("tool-live"),
      sessionId: session.id,
      subagentId: null,
      tool: "shell_exec",
      startedAt: now + 2_800,
      endedAt: now + 3_150,
      ok: false,
      summary: "ffprobe episode1_preview.mp4 -show_streams (audio still absent)",
      risk: "low",
      approvedBy: "user",
    },
  ];

  const todos: TodoItem[] = [
    ...(store.todos[session.id] ?? []),
    {
      id: nextAgentId("todo-live"),
      sessionId: session.id,
      text: "Fold storyboard notes into the shot list",
      status: "pending",
      createdBy: "agent",
      updatedAt: now + 3_250,
    },
  ];

  const subagent: SubAgentNode = {
    id: nextAgentId("sub"),
    sessionId: session.id,
    parentId: null,
    name: "Render Agent",
    role: "render",
    model: session.model,
    state: "COMPLETED",
    task: "Verify the scene 14 render graph after the stem re-export",
    tokens: { input: 2_600, output: 700, cacheRead: 900, cacheWrite: 0, total: 4_200, costUsd: 0.01 },
    currentTool: null,
    startedAt: now + 3_400,
    endedAt: now + 3_700,
    children: [],
  };

  const message: AgentMessage = {
    id: messageId,
    sessionId: session.id,
    role: "assistant",
    at: now + 3_500,
    phase: "final",
    parts: [
      { kind: "text", text },
      { kind: "tool_call", callId: tools[0].id, tool: tools[0].tool, summary: tools[0].summary, risk: "low" },
      { kind: "tool_result", callId: tools[0].id, tool: tools[0].tool, ok: true, summary: tools[0].summary, durationMs: 350 },
      { kind: "tool_call", callId: tools[1].id, tool: tools[1].tool, summary: tools[1].summary, risk: "low" },
      { kind: "tool_result", callId: tools[1].id, tool: tools[1].tool, ok: false, summary: tools[1].summary, durationMs: 420 },
      { kind: "subagent", subagentId: subagent.id, name: subagent.name, role: subagent.role, state: "COMPLETED" },
    ],
    model: session.model,
    tokens: usageTotals,
    attachments: [],
  };

  const logEntry: LogEntry = {
    seq: (store.logs[session.id]?.at(-1)?.seq ?? 0) + 1,
    sessionId: session.id,
    at: now + 4_000,
    level: "info",
    source: "agent",
    message: "turn complete · stem re-export queued · storyboard notes pending",
  };

  const usage: AgentUsage = {
    sessionId: session.id,
    totals: usageTotals,
    byModel: previousUsage?.byModel.length
      ? previousUsage.byModel.map((entry) =>
          entry.model === (session.model ?? "")
            ? { model: entry.model, totals: bumpTotals(entry.totals, 4_200, 900, 0.01) }
            : entry,
        )
      : [{ model: session.model ?? "unknown", totals: usageTotals }],
    byTool: [
      ...(previousUsage?.byTool ?? []),
      { tool: tools[0].tool, calls: 1, durationMs: 350 },
      { tool: tools[1].tool, calls: 1, durationMs: 420 },
    ],
    requests: (previousUsage?.requests ?? 0) + 1,
    failures: previousUsage?.failures ?? 0,
    startedAt: previousUsage?.startedAt ?? session.createdAt,
    lastTurnAt: now + 3_900,
  };

  return {
    sessionId: session.id,
    turnId,
    startedAt: now,
    completeAt: now + 3_500,
    chunks: chunkText(text, 8),
    message,
    tools,
    todos,
    subagent,
    subagentMessages: [
      {
        id: nextAgentId("msg-sub"),
        sessionId: session.id,
        role: "user",
        at: now + 3_400,
        phase: "final",
        parts: [{ kind: "text", text: subagent.task }],
        model: null,
        tokens: null,
        attachments: [],
      },
      {
        id: nextAgentId("msg-sub"),
        sessionId: session.id,
        role: "assistant",
        at: now + 3_500,
        phase: "final",
        parts: [{ kind: "text", text: "Render graph clean after the stem re-export; no new blockers." }],
        model: subagent.model,
        tokens: subagent.tokens,
        attachments: [],
      },
    ],
    subagentLogs: [
      { seq: logEntry.seq + 1, sessionId: session.id, at: now + 3_600, level: "info", source: subagent.id, message: `${subagent.name} started` },
      { seq: logEntry.seq + 2, sessionId: session.id, at: now + 3_900, level: "info", source: subagent.id, message: "render graph verified" },
    ],
    subagentTools: [
      {
        id: nextAgentId("tool-sub"),
        sessionId: session.id,
        subagentId: subagent.id,
        tool: "render_graph_inspect",
        startedAt: now + 3_450,
        endedAt: now + 3_600,
        ok: true,
        summary: "inspect nodes 10-18",
        risk: "low",
        approvedBy: "policy",
      },
    ],
    subagentTodos: [
      { id: nextAgentId("todo-sub"), sessionId: session.id, text: subagent.task, status: "completed", createdBy: "agent", updatedAt: now + 3_600 },
    ],
    log: logEntry,
    usage,
  };
}

function scheduleTurnEvents(turn: PendingTurn): void {
  const { sessionId } = turn;
  scheduleMockEvent(50, "agent.turn.started", { sessionId, turnId: turn.turnId, at: turn.startedAt + 50 });
  turn.chunks.forEach((delta, index) => {
    const at = turn.startedAt + 250 + index * 250;
    scheduleMockEvent(250 + index * 250, "agent.message.delta", {
      sessionId,
      messageId: turn.message.id,
      role: "assistant",
      delta,
      at,
    });
  });
  const [first, second] = turn.tools;
  scheduleMockEvent(2_250, "agent.tool.started", { sessionId, tool: { ...first, ok: null, endedAt: null } });
  scheduleMockEvent(2_600, "agent.tool.completed", { sessionId, tool: first });
  scheduleMockEvent(2_750, "agent.tool.started", { sessionId, tool: { ...second, ok: null, endedAt: null } });
  scheduleMockEvent(3_100, "agent.tool.completed", { sessionId, tool: second });
  scheduleMockEvent(3_250, "agent.todo.updated", { sessionId, todos: turn.todos });
  scheduleMockEvent(3_400, "agent.subagent.started", { sessionId, subagent: { ...turn.subagent, state: "RUNNING", endedAt: null } });
  scheduleMockEvent(3_700, "agent.message.completed", { sessionId, message: turn.message });
  scheduleMockEvent(3_800, "agent.subagent.completed", {
    sessionId,
    subagentId: turn.subagent.id,
    state: "COMPLETED",
    tokens: turn.subagent.tokens,
  });
  scheduleMockEvent(3_900, "agent.usage.updated", { sessionId, usage: turn.usage });
  scheduleMockEvent(4_000, "agent.log.appended", { sessionId, entry: turn.log });
}


import type {
  AgentMessage,
  AgentSessionDetail,
  AgentUsage,
  LogEntry,
  SubAgentDetail,
  SubAgentNode,
  TodoItem,
  TokenTotals,
  ToolInvocation,
} from "../../../shared/types/agent";

export interface PendingTurn {
  sessionId: string;
  turnId: string;
  startedAt: number;
  completeAt: number;
  chunks: string[];
  message: AgentMessage;
  tools: [ToolInvocation, ToolInvocation];
  todos: TodoItem[];
  subagent: SubAgentNode;
  subagentMessages: AgentMessage[];
  subagentLogs: LogEntry[];
  subagentTools: ToolInvocation[];
  subagentTodos: TodoItem[];
  log: LogEntry;
  usage: AgentUsage;
}

export interface AgentMockStore {
  sessions: AgentSessionDetail[];
  messages: Record<string, AgentMessage[]>;
  subagents: Record<string, SubAgentNode[]>;
  subagentDetails: Record<string, SubAgentDetail>;
  todos: Record<string, TodoItem[]>;
  tools: Record<string, ToolInvocation[]>;
  logs: Record<string, LogEntry[]>;
  usage: Record<string, AgentUsage>;
  pending: PendingTurn[];
  sequence: number;
}

const MODEL_MAIN = "nex-agi/nex-n2.5-mini:free";
const WORKSPACE = String.raw`D:\code_ca_nhan\some-project`;

function totals(
  input: number | null,
  output: number | null,
  cacheRead: number | null,
  cacheWrite: number | null,
  costUsd: number | null,
): TokenTotals {
  return {
    input,
    output,
    cacheRead,
    cacheWrite,
    total: input != null && output != null ? input + output + (cacheRead ?? 0) + (cacheWrite ?? 0) : null,
    costUsd,
  };
}

const NO_USAGE: AgentUsage = {
  sessionId: "",
  totals: totals(null, null, null, null, null),
  byModel: [],
  byTool: [],
  requests: null,
  failures: null,
  startedAt: 0,
  lastTurnAt: null,
};

function buildFixtures(): AgentMockStore {
  const now = Date.now();
  const at = (minutesAgo: number) => now - Math.round(minutesAgo * 60_000);
  let seq = 0;
  const nextSeq = () => {
    seq += 1;
    return seq;
  };

  const message = (
    id: string,
    sessionId: string,
    role: AgentMessage["role"],
    minutesAgo: number,
    parts: AgentMessage["parts"],
    model: string | null = null,
    tokens: TokenTotals | null = null,
    attachments: AgentMessage["attachments"] = [],
  ): AgentMessage => ({ id, sessionId, role, at: at(minutesAgo), phase: "final", parts, model, tokens, attachments });

  const todo = (id: string, sessionId: string, text: string, status: TodoItem["status"], minutesAgo: number): TodoItem => ({
    id,
    sessionId,
    text,
    status,
    createdBy: "agent",
    updatedAt: at(minutesAgo),
  });

  const tool = (
    id: string,
    sessionId: string,
    subagentId: string | null,
    name: string,
    startedAt: number,
    endedAt: number | null,
    ok: boolean | null,
    summary: string,
    risk: ToolInvocation["risk"],
    approvedBy: ToolInvocation["approvedBy"],
  ): ToolInvocation => ({ id, sessionId, subagentId, tool: name, startedAt, endedAt, ok, summary, risk, approvedBy });

  const log = (n: number, sessionId: string, minutesAgo: number, level: LogEntry["level"], source: string, text: string): LogEntry => ({
    seq: n,
    sessionId,
    at: at(minutesAgo),
    level,
    source,
    message: text,
  });

  const sessions: AgentSessionDetail[] = [
    {
      id: "sess-a1b2c3",
      title: "Film pipeline: Episode 1",
      model: MODEL_MAIN,
      runtimeState: "RUNNING",
      createdAt: at(38),
      updatedAt: at(2),
      turnCount: 12,
      tokens: totals(184_300, 42_300, 98_100, 12_400, 0.42),
      activeSubagents: 2,
      lastMessagePreview: "Render graph check found one blocker: scene 14 is missing its audio stem.",
      workspaceRoot: WORKSPACE,
      parentTaskId: null,
      elapsedMs: null,
      cancellable: true,
    },
    {
      id: "sess-d4e5f6",
      title: "Router config audit",
      model: "openai/gpt-4.1-mini",
      runtimeState: "COMPLETED",
      createdAt: at(196),
      updatedAt: at(184),
      turnCount: 6,
      tokens: totals(null, null, null, null, null),
      activeSubagents: 0,
      lastMessagePreview: "Audit complete — two providers are missing health probes.",
      workspaceRoot: WORKSPACE,
      parentTaskId: null,
      elapsedMs: 1_248_000,
      cancellable: false,
    },
    {
      id: "sess-g7h8i9",
      title: "Asset import batch",
      model: "anthropic/claude-sonnet-4",
      runtimeState: "FAILED",
      createdAt: at(143),
      updatedAt: at(139),
      turnCount: 3,
      tokens: totals(22_100, 3_400, null, null, null),
      activeSubagents: 0,
      lastMessagePreview: "Import aborted: 41 assets failed decoding.",
      workspaceRoot: WORKSPACE,
      parentTaskId: null,
      elapsedMs: 186_000,
      cancellable: false,
    },
  ];

  const sessionMessages: Record<string, AgentMessage[]> = {
    "sess-a1b2c3": [
      message("msg-a1", "sess-a1b2c3", "user", 34,
        [{ kind: "text", text: "Run Episode 1 through the storyboard stage and flag anything blocking the render." }],
        null, null, [{ id: "att-brief", name: "ep1-storyboard-brief.pdf", kind: "file", sizeBytes: 184_320 }],
      ),
      message("msg-a2", "sess-a1b2c3", "assistant", 33,
        [
          { kind: "thinking", text: "The request is a pipeline run, not a code change. Scan the film project, check the latest storyboard revision, then delegate a visual pass to the storyboard sub-agent." },
          { kind: "text", text: "Starting with a project scan, then I'll hand the visual pass to the storyboard agent." },
          { kind: "tool_call", callId: "call-scan", tool: "project_scan", summary: "scan Episode 1 sources for stale and missing artifacts", risk: "low" },
        ],
        MODEL_MAIN, totals(18_240, 1_120, 9_800, 1_200, 0.02),
      ),
      message("msg-a3", "sess-a1b2c3", "tool", 33,
        [{ kind: "tool_result", callId: "call-scan", tool: "project_scan", ok: true, summary: "4,812 files · 3 stale renders · 1 missing stem", durationMs: 820 }],
      ),
      message("msg-a4", "sess-a1b2c3", "assistant", 31,
        [
          { kind: "text", text: "The scan found a stale storyboard revision and one missing audio stem. I want to probe the rendered preview with ffprobe before touching the stem — that needs shell access." },
          { kind: "approval", approvalId: "ap-1", tool: "shell_exec", reason: "Run ffprobe on out/episode1_preview.mp4 to confirm which streams are present.", state: "approved" },
        ],
        MODEL_MAIN, totals(21_400, 980, 11_200, 1_100, 0.03),
      ),
      message("msg-a5", "sess-a1b2c3", "user", 30,
        [{ kind: "text", text: "Approved — go ahead." }],
      ),
      message("msg-a6", "sess-a1b2c3", "assistant", 29,
        [
          { kind: "tool_call", callId: "call-probe", tool: "shell_exec", summary: "ffprobe out/episode1_preview.mp4", risk: "medium" },
        ],
        MODEL_MAIN,
      ),
      message("msg-a7", "sess-a1b2c3", "tool", 29,
        [{ kind: "tool_result", callId: "call-probe", tool: "shell_exec", ok: true, summary: "video: h264 1920x1080 · audio: absent", durationMs: 1_240 }],
      ),
      message("msg-a8", "sess-a1b2c3", "assistant", 24,
        [
          { kind: "text", text: "Delegated the storyboard pass to Storyboard Agent. It is reviewing scene 14 now; I'll fold its notes into the shot list when it reports back." },
          { kind: "subagent", subagentId: "sub-storyboard", name: "Storyboard Agent", role: "storyboard", state: "RUNNING" },
        ],
        MODEL_MAIN, totals(16_800, 860, 8_400, 0, 0.02),
      ),
      message("msg-a9", "sess-a1b2c3", "assistant", 2,
        [
          { kind: "text", text: "Render graph check found one blocker: scene 14 is missing its audio stem. I queued a re-export of the stem and left the rest of the pipeline running." },
          { kind: "error", message: "Node 14 (audio_mix) failed: referenced stem 'score_ep1_v3.wav' is missing from the project cache.", code: "RENDER_NODE_FAILED" },
        ],
        MODEL_MAIN, totals(12_400, 640, 6_100, 0, 0.02),
      ),
    ],
    "sess-d4e5f6": [
      message("msg-d1", "sess-d4e5f6", "user", 195, [{ kind: "text", text: "Audit the router provider configuration for missing health probes." }]),
      message("msg-d2", "sess-d4e5f6", "assistant", 190,
        [
          { kind: "thinking", text: "Compare each configured provider against the health-probe matrix." },
          { kind: "text", text: "I checked every configured provider against the health-probe matrix." },
          { kind: "tool_call", callId: "call-audit", tool: "router_probe", summary: "probe five configured providers", risk: "low" },
        ],
        "openai/gpt-4.1-mini",
      ),
      message("msg-d3", "sess-d4e5f6", "assistant", 184,
        [{ kind: "text", text: "Audit complete — two providers are missing health probes." }],
        "openai/gpt-4.1-mini",
      ),
    ],
    "sess-g7h8i9": [
      message("msg-g1", "sess-g7h8i9", "user", 143, [{ kind: "text", text: "Import the new texture batch from the asset inbox." }]),
      message("msg-g2", "sess-g7h8i9", "assistant", 139,
        [
          { kind: "text", text: "Import started, then aborted when decoding failed on the first texture set." },
          { kind: "error", message: "Import aborted: 41 assets failed decoding (unsupported EXR colour space).", code: "DECODE_FAILED" },
        ],
        "anthropic/claude-sonnet-4",
      ),
    ],
  };

  const subagent = (
    id: string,
    name: string,
    role: string,
    model: string,
    state: SubAgentNode["state"],
    task: string,
    tokenTotal: number | null,
    currentTool: string | null,
    startedMinutesAgo: number,
    endedMinutesAgo: number | null,
  ): SubAgentNode => ({
    id,
    sessionId: "sess-a1b2c3",
    parentId: null,
    name,
    role,
    model,
    state,
    task,
    tokens: totals(tokenTotal == null ? null : Math.round(tokenTotal * 0.7), tokenTotal == null ? null : Math.round(tokenTotal * 0.3), null, null, null),
    currentTool,
    startedAt: at(startedMinutesAgo),
    endedAt: endedMinutesAgo == null ? null : at(endedMinutesAgo),
    children: [],
  });

  const subagents: SubAgentNode[] = [
    subagent("sub-writer", "Writer Agent", "writer", "openai/gpt-4.1-mini", "COMPLETED", "Rewrite scene 4 dialogue to match the new tone", 28_400, null, 40, 22),
    subagent("sub-storyboard", "Storyboard Agent", "storyboard", MODEL_MAIN, "RUNNING", "Storyboard the Episode 1 beats and mark visual continuity risks", 12_800, "grep_text", 24, null),
    subagent("sub-asset", "Asset Agent", "asset", "anthropic/claude-sonnet-4", "RUNNING", "Re-export the missing score stem and index scene 14 assets", 8_900, "asset_export", 12, null),
    subagent("sub-unreal", "Unreal Bridge Agent", "unreal", "openai/gpt-4.1-mini", "COMPLETED", "Sync the cockpit set from the Ceres station blockout", 41_200, null, 52, 35),
  ];

  const subagentDetails: Record<string, SubAgentDetail> = {};
  for (const node of subagents) {
    const id = node.id;
    subagentDetails[id] = {
      ...node,
      messages: [
        message(`msg-${id}-1`, node.sessionId, "user", 25, [{ kind: "text", text: node.task }]),
        message(
          `msg-${id}-2`,
          node.sessionId,
          "assistant",
          24,
          [
            { kind: "text", text: `${node.name} picked up the task and reported an in-progress update.` },
            ...(node.currentTool ? [{ kind: "tool_call" as const, callId: `call-${id}`, tool: node.currentTool, summary: node.task, risk: "low" as const }] : []),
          ],
          node.model,
          node.tokens,
        ),
      ],
      logs: [
        log(nextSeq(), node.sessionId, 24, "info", id, `${node.name} started`),
        log(nextSeq(), node.sessionId, 12, "debug", id, "checkpoint written"),
      ],
      tools: [
        tool(`tool-${id}-1`, node.sessionId, id, node.currentTool ?? "read_file", at(23), at(22.5), true, node.task, "low", "policy"),
      ],
      todos: [
        todo(`todo-${id}-1`, node.sessionId, node.task, node.state === "COMPLETED" ? "completed" : "in_progress", 22),
      ],
    };
  }

  const usage: Record<string, AgentUsage> = {
    "sess-a1b2c3": {
      sessionId: "sess-a1b2c3",
      totals: totals(184_300, 42_300, 98_100, 12_400, 0.42),
      byModel: [
        { model: MODEL_MAIN, totals: totals(151_900, 38_900, 92_000, 12_400, 0.32) },
        { model: "openai/gpt-4.1-mini", totals: totals(32_400, 3_400, 6_100, 0, 0.1) },
      ],
      byTool: [
        { tool: "project_scan", calls: 3, durationMs: 2_460 },
        { tool: "shell_exec", calls: 2, durationMs: 2_980 },
        { tool: "asset_export", calls: 1, durationMs: 4_100 },
      ],
      requests: 12,
      failures: 1,
      startedAt: at(38),
      lastTurnAt: at(2),
    },
    "sess-d4e5f6": { ...NO_USAGE, sessionId: "sess-d4e5f6", startedAt: at(196) },
    "sess-g7h8i9": { ...NO_USAGE, sessionId: "sess-g7h8i9", requests: 3, failures: 1, startedAt: at(143) },
  };

  return {
    sessions,
    messages: sessionMessages,
    subagents: { "sess-a1b2c3": subagents },
    subagentDetails,
    todos: {
      "sess-a1b2c3": [
        todo("todo-a1", "sess-a1b2c3", "Read the Episode 1 storyboard revision", "completed", 31),
        todo("todo-a2", "sess-a1b2c3", "Scan the project for blocking issues", "completed", 28),
        todo("todo-a3", "sess-a1b2c3", "Approve the shell probe of the preview render", "completed", 26),
        todo("todo-a4", "sess-a1b2c3", "Delegate the storyboard pass", "in_progress", 24),
        todo("todo-a5", "sess-a1b2c3", "Re-export the missing score stem", "pending", 20),
      ],
    },
    tools: {
      "sess-a1b2c3": [
        tool("tool-scan", "sess-a1b2c3", null, "project_scan", at(33), at(32.99), true, "4,812 files · 3 stale renders · 1 missing stem", "low", "policy"),
        tool("tool-probe", "sess-a1b2c3", null, "shell_exec", at(29), at(28.98), true, "ffprobe out/episode1_preview.mp4 -show_streams", "medium", "user"),
        tool("tool-export", "sess-a1b2c3", null, "asset_export", at(12), null, null, "re-export score_ep1_v3.wav", "low", "policy"),
        tool("tool-render", "sess-a1b2c3", null, "render_preview", at(6), at(5.7), false, "ffmpeg exited 1: no audio stream", "low", "policy"),
      ],
    },
    logs: {
      "sess-a1b2c3": [
        log(1, "sess-a1b2c3", 38, "info", "runtime", "session started, workspace D:\\code_ca_nhan\\some-project"),
        log(2, "sess-a1b2c3", 34, "info", "agent", "turn 1 accepted"),
        log(3, "sess-a1b2c3", 33, "debug", "tool", "project_scan finished in 820 ms"),
        log(4, "sess-a1b2c3", 31, "warn", "policy", "shell_exec requires approval (risk medium)"),
        log(5, "sess-a1b2c3", 30, "info", "policy", "approval ap-1 granted by operator"),
        log(6, "sess-a1b2c3", 29, "info", "tool", "ffprobe: audio stream absent"),
        log(7, "sess-a1b2c3", 24, "info", "subagent", "storyboard queued for scene 14"),
        log(8, "sess-a1b2c3", 12, "info", "tool", "asset_export started: score_ep1_v3.wav"),
        log(9, "sess-a1b2c3", 6, "error", "tool", "render_preview failed: ffmpeg exited 1 (no audio stream)"),
        log(10, "sess-a1b2c3", 2, "warn", "agent", "blocker recorded: scene 14 audio stem missing"),
      ],
      "sess-d4e5f6": [
        log(1, "sess-d4e5f6", 196, "info", "runtime", "session started"),
        log(2, "sess-d4e5f6", 184, "info", "agent", "audit complete, 2 providers missing probes"),
      ],
      "sess-g7h8i9": [
        log(1, "sess-g7h8i9", 143, "info", "runtime", "session started"),
        log(2, "sess-g7h8i9", 139, "error", "tool", "asset import failed: unsupported EXR colour space"),
      ],
    },
    usage,
    pending: [],
    sequence: seq,
  };
}

let store: AgentMockStore = buildFixtures();

export function agentFixtures(): AgentMockStore {
  return store;
}

export function resetAgentFixtures(): AgentMockStore {
  store = buildFixtures();
  return store;
}

/** Deterministic ids across a test run. */
export function nextAgentId(prefix: string): string {
  store.sequence += 1;
  return `${prefix}-${store.sequence}`;
}

/** Commits a finished streamed turn into the store exactly once. */
export function finalizePendingTurns(sessionId: string): void {
  const now = Date.now();
  const done = store.pending.filter((turn) => turn.sessionId === sessionId && now >= turn.completeAt);
  if (done.length === 0) return;
  store.pending = store.pending.filter((turn) => !done.includes(turn));
  for (const turn of done) {
    const session = store.sessions.find((item) => item.id === turn.sessionId);
    if (session) {
      session.updatedAt = now;
      session.turnCount += 1;
      session.tokens = turn.usage.totals;
      session.activeSubagents += 1;
      const textPart = turn.message.parts.find((part) => part.kind === "text");
      if (textPart && textPart.kind === "text") session.lastMessagePreview = textPart.text.slice(0, 140);
    }
    store.messages[sessionId] = [...(store.messages[sessionId] ?? []), turn.message];
    store.todos[sessionId] = turn.todos;
    store.tools[sessionId] = [...turn.tools, ...(store.tools[sessionId] ?? [])];
    store.subagents[sessionId] = [...(store.subagents[sessionId] ?? []), turn.subagent];
    store.subagentDetails[turn.subagent.id] = {
      ...turn.subagent,
      messages: turn.subagentMessages,
      logs: turn.subagentLogs,
      tools: turn.subagentTools,
      todos: turn.subagentTodos,
    };
    store.logs[sessionId] = [...(store.logs[sessionId] ?? []), turn.log];
    store.usage[sessionId] = turn.usage;
  }
}

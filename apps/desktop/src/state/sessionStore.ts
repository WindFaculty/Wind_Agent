import { create } from "zustand";
import type {
  ChangeSetFileChange,
  ChangeSource,
  ContentBlock,
  ModelRef,
  SearchCitation,
  SessionItem,
  SessionLoadResult,
  SessionMode,
  SessionUpdate,
  TodoItem,
  ToolKind,
  ToolStatus,
  TokenUsage,
  TurnState,
} from "../generated/protocol";

export type PermissionRequested = Extract<SessionUpdate, { type: "permission_requested" }>;
export type RoutingDecision = Extract<SessionUpdate, { type: "routing_decided" }>;
export type BrowserStep = Extract<SessionUpdate, { type: "browser_step" }>;
export type PlanProposal = Extract<SessionUpdate, { type: "plan_proposed" }>;
export type HookRanEvent = Extract<SessionUpdate, { type: "hook_ran" }>;
type SpecUpdate = Extract<SessionUpdate, { type: "spec_updated" }>;
type RewindEvent = Extract<SessionUpdate, { type: "rewound" }>;

export interface HookRunRecord {
  seq: number;
  turnId?: string;
  update: HookRanEvent;
}

export interface PendingPermission {
  request: PermissionRequested;
  turnId?: string;
}

export interface AppliedChangeSet {
  changesetId: string;
  turnId?: string;
  source: ChangeSource;
  files: ChangeSetFileChange[];
  seq: number;
}

export interface ModelCallRetryState {
  attempt: number;
  maxAttempts?: number;
  delayMs: number;
  reason: string;
}

export interface ModelCallState {
  callId: string;
  providerId: string;
  modelId: string;
  protocol: string;
  finished: boolean;
  stopReason?: string;
  error?: string;
  usage?: TokenUsage;
  retry?: ModelCallRetryState;
}

export interface BrowserStepRecord {
  seq: number;
  step: BrowserStep;
}

export type ChatItemKind =
  | "user"
  | "system_note"
  | "assistant"
  | "reasoning"
  | "tool"
  | "subagent";

export interface SubagentState {
  childSessionId: string;
  agent: string;
  version?: string;
  task: string;
  status: string;
  startedAt: number;
  finishedAt?: number;
  summaryItemId?: string;
}

export interface ToolCallState {
  toolCallId: string;
  tool: string;
  title: string;
  kind: ToolKind;
  status: ToolStatus;
  argsPreview?: string;
  outputPreview?: string;
  contentRef?: string;
  citations?: SearchCitation[];
  /** Wall clock from the live event stream; absent for replayed history. */
  startedAt?: number;
  finishedAt?: number;
}

export interface ChatItemState {
  itemId: string;
  seq: number;
  kind: ChatItemKind;
  text: string;
  content?: ContentBlock[];
  complete: boolean;
  tool?: ToolCallState;
  subagent?: SubagentState;
}

export interface TurnRecord {
  turnId: string;
  parentTurnId?: string;
  modelRef?: ModelRef;
  calls: ModelCallState[];
  itemIds: string[];
  state?: TurnState;
  stopReason?: string;
  error?: string;
  safetyVerdicts?: Extract<SessionUpdate, { type: "safety_verdict" }>[];
  routing?: RoutingDecision;
  routingNotes?: RoutingDecision[];
  startedSeq: number;
  /** Wall clock from live events; history replays leave these unset. */
  startedAt?: number;
  finishedAt?: number;
  /** Created from a page that began mid-turn; merged when the real turn id appears. */
  synthetic?: boolean;
}

export interface SessionRecord {
  sessionId: string;
  loaded: boolean;
  loading: boolean;
  resyncing: boolean;
  nextSeq: number;
  pending: Record<number, SessionUpdate>;
  turns: TurnRecord[];
  items: Record<string, ChatItemState>;
  currentTurnId?: string;
  modelRef?: ModelRef;
  todo: TodoItem[];
  compacting: { tokensBefore: number } | null;
  permissions: Record<string, PendingPermission>;
  changesets: AppliedChangeSet[];
  browserSteps: BrowserStepRecord[];
  mode?: { seq: number; value: SessionMode };
  plans: { seq: number; proposal: PlanProposal }[];
  executedPlans: ReadonlySet<string>;
  spec?: { seq: number; update: SpecUpdate };
  checkpointSeq: number;
  rewinds: { seq: number; update: RewindEvent }[];
  hookRuns: HookRunRecord[];
  memorySeq: number;
  restoredFiles?: { checkpointId: string; rescueId: string };
  loadingPlanHistory: boolean;
  planHistoryError: boolean;
  hasMoreBefore: boolean;
  oldestSeq?: number;
  loadingMore: boolean;
  loadError?: string;
  /** `true` khi phiên chạy trong máy ảo dùng chung (G7 P5). */
  sharedVm?: boolean;
  /** Thông báo tiếng Việt khi tạo phiên máy ảo bị rơi về host auto (REQ-G7-012). */
  fallbackNotice?: string;
  /** True while a history page is replayed; timing fields stay unset then. */
  replaying?: boolean;
}

export type SessionLoader = (afterSeq: number) => Promise<SessionLoadResult>;
export type HistoryLoader = (beforeSeq?: number) => Promise<SessionLoadResult>;

export interface SessionStoreState {
  sessions: Record<string, SessionRecord>;
  markLoaded(sessionId: string, modelRef?: ModelRef): void;
  setFallbackNotice(sessionId: string, notice: string): void;
  clearFallbackNotice(sessionId: string): void;
  ingest(sessionId: string, seq: number, update: SessionUpdate, load?: SessionLoader): void;
  loadHistory(sessionId: string, load: HistoryLoader, includePlanning?: boolean): Promise<void>;
  loadMore(sessionId: string, load: HistoryLoader): Promise<void>;
  recordFileRestore(sessionId: string, checkpointId: string, rescueId: string): void;
  forget(sessionId: string): void;
  flushStreaming(sessionId?: string): void;
}

function emptySession(sessionId: string): SessionRecord {
  return {
    sessionId,
    loaded: false,
    loading: false,
    resyncing: false,
    nextSeq: 1,
    pending: {},
    turns: [],
    items: {},
    todo: [],
    compacting: null,
    permissions: {},
    changesets: [],
    browserSteps: [],
    plans: [],
    executedPlans: new Set(),
    checkpointSeq: 0,
    rewinds: [],
    hookRuns: [],
    memorySeq: 0,
    loadingPlanHistory: false,
    planHistoryError: false,
    hasMoreBefore: false,
    loadingMore: false,
  };
}

function cloneSession(session: SessionRecord): SessionRecord {
  return {
    ...session,
    pending: { ...session.pending },
    turns: [...session.turns],
    items: { ...session.items },
    todo: [...session.todo],
    permissions: { ...session.permissions },
    changesets: [...session.changesets],
    browserSteps: [...session.browserSteps],
    hookRuns: [...session.hookRuns],
  };
}

function withCurrentTurn(
  session: SessionRecord,
  createTurnId: string,
  seq: number,
): { turn: TurnRecord; index: number } {
  let index = session.turns.findIndex((turn) => turn.turnId === session.currentTurnId);
  if (index === -1) {
    const synthetic = session.currentTurnId === undefined;
    const turn: TurnRecord = {
      turnId: session.currentTurnId ?? createTurnId,
      calls: [],
      itemIds: [],
      startedSeq: seq,
      ...(synthetic ? { synthetic: true } : {}),
    };
    session.turns.push(turn);
    session.currentTurnId = turn.turnId;
    index = session.turns.length - 1;
  }
  return { turn: session.turns[index] as TurnRecord, index };
}

/** A page can start mid-turn; adopt the real id when a later event carries it. */
function adoptSyntheticTurn(
  session: SessionRecord,
  turnId: string,
  seq: number,
): number {
  let index = -1;
  for (let candidate = session.turns.length - 1; candidate >= 0; candidate -= 1) {
    const turn = session.turns[candidate];
    if (!turn?.synthetic || turn.state !== undefined) continue;
    // A completion follows the synthetic start; an older page may bring the
    // real turn_started that precedes it.
    if (turn.startedSeq <= seq || candidate === 0) {
      index = candidate;
      break;
    }
  }
  if (index === -1) return -1;
  const synthetic = session.turns[index] as TurnRecord;
  session.turns[index] = {
    ...synthetic,
    turnId,
    startedSeq: Math.min(synthetic.startedSeq, seq),
    synthetic: false,
  };
  if (session.currentTurnId === synthetic.turnId) session.currentTurnId = turnId;
  return index;
}

function sortSessionOrder(session: SessionRecord): void {
  session.turns.sort((left, right) => left.startedSeq - right.startedSeq);
  for (const turn of session.turns) {
    turn.itemIds.sort(
      (left, right) => (session.items[left]?.seq ?? 0) - (session.items[right]?.seq ?? 0),
    );
  }
  session.changesets.sort((left, right) => left.seq - right.seq);
  session.browserSteps.sort((left, right) => left.seq - right.seq);
  session.hookRuns.sort((left, right) => left.seq - right.seq);
}

function replaceTurn(session: SessionRecord, index: number, turn: TurnRecord): void {
  session.turns[index] = turn;
}

function clearActiveCallRetry(session: SessionRecord): void {
  const index = session.turns.findIndex((turn) => turn.turnId === session.currentTurnId);
  if (index === -1) return;
  const turn = session.turns[index] as TurnRecord;
  if (!turn.calls.some((call) => !call.finished && call.retry !== undefined)) return;
  replaceTurn(session, index, {
    ...turn,
    calls: turn.calls.map((call) => {
      if (call.finished || call.retry === undefined) return call;
      const { retry: _removed, ...rest } = call;
      return rest;
    }),
  });
}

function addItemToTurn(session: SessionRecord, turnId: string | undefined, itemId: string, seq: number): void {
  const index = session.turns.findIndex((turn) => turn.turnId === turnId);
  if (index === -1) {
    const { turn, index: createdIndex } = withCurrentTurn(session, `turn-${seq}`, seq);
    replaceTurn(session, createdIndex, { ...turn, itemIds: [...turn.itemIds, itemId] });
    return;
  }
  const turn = session.turns[index] as TurnRecord;
  if (turn.itemIds.includes(itemId)) return;
  replaceTurn(session, index, { ...turn, itemIds: [...turn.itemIds, itemId] });
}

function setItem(session: SessionRecord, seq: number, itemId: string, create: () => ChatItemState): void {
  if (session.items[itemId]) return;
  session.items[itemId] = create();
  addItemToTurn(session, session.currentTurnId, itemId, seq);
}

/** Event timestamps only make sense for live updates, not replayed history. */
function liveNow(session: SessionRecord): number | undefined {
  return session.replaying === true ? undefined : Date.now();
}

function applyPlanUpdate(session: SessionRecord, seq: number, update: SessionUpdate): void {
  switch (update.type) {
    case "mode_changed":
      if (seq > (session.mode?.seq ?? 0)) session.mode = { seq, value: update.mode };
      return;
    case "plan_proposed":
      if (!session.plans.some((entry) => entry.seq === seq)) {
        session.plans = [...session.plans, { seq, proposal: update }]
          .sort((left, right) => right.seq - left.seq);
      }
      return;
    case "plan_executed":
      if (!session.executedPlans.has(update.plan_id)) {
        session.executedPlans = new Set([...session.executedPlans, update.plan_id]);
      }
      return;
    case "spec_updated":
      if (seq > (session.spec?.seq ?? 0)) session.spec = { seq, update };
      return;
  }
}

function applyUpdate(session: SessionRecord, seq: number, update: SessionUpdate): void {
  switch (update.type) {
    case "turn_started": {
      const startedAt = liveNow(session);
      if (!session.turns.some((turn) => turn.turnId === update.turn_id)) {
        const adopted = adoptSyntheticTurn(session, update.turn_id, seq);
        if (adopted === -1) {
          session.turns.push({
            turnId: update.turn_id,
            parentTurnId: update.parent_turn_id,
            modelRef: update.model_ref,
            calls: [],
            itemIds: [],
            startedSeq: seq,
            ...(startedAt === undefined ? {} : { startedAt }),
          });
        } else {
          const turn = session.turns[adopted] as TurnRecord;
          session.turns[adopted] = {
            ...turn,
            parentTurnId: update.parent_turn_id,
            modelRef: update.model_ref,
            ...(startedAt === undefined ? {} : { startedAt }),
          };
        }
      }
      session.currentTurnId = update.turn_id;
      session.modelRef = update.model_ref;
      return;
    }
    case "user_message": {
      setItem(session, seq, update.item_id, () => ({
        itemId: update.item_id,
        seq,
        kind: update.system ? "system_note" : "user",
        text: "",
        content: update.content,
        complete: true,
      }));
      return;
    }
    case "agent_message_chunk": {
      clearActiveCallRetry(session);
      const item = session.items[update.item_id];
      if (item) {
        session.items[update.item_id] = { ...item, text: item.text + update.text };
      } else {
        setItem(session, seq, update.item_id, () => ({
          itemId: update.item_id,
          seq,
          kind: "assistant",
          text: update.text,
          complete: false,
        }));
      }
      return;
    }
    case "agent_reasoning_chunk": {
      clearActiveCallRetry(session);
      const item = session.items[update.item_id];
      if (item) {
        session.items[update.item_id] = { ...item, text: item.text + update.text };
      } else {
        setItem(session, seq, update.item_id, () => ({
          itemId: update.item_id,
          seq,
          kind: "reasoning",
          text: update.text,
          complete: false,
        }));
      }
      return;
    }
    case "item_completed": {
      const item = session.items[update.item_id];
      if (item) session.items[update.item_id] = { ...item, complete: true };
      return;
    }
    case "tool_call": {
      clearActiveCallRetry(session);
      const startedAt = liveNow(session);
      setItem(session, seq, update.item_id, () => ({
        itemId: update.item_id,
        seq,
        kind: "tool",
        text: "",
        complete: false,
        tool: {
          toolCallId: update.tool_call_id,
          tool: update.tool,
          title: update.title,
          kind: update.kind,
          status: "pending",
          argsPreview: update.args_preview,
          ...(startedAt === undefined ? {} : { startedAt }),
        },
      }));
      return;
    }
    case "tool_call_update": {
      const finishedAt =
        update.status === "completed" ||
        update.status === "failed" ||
        update.status === "denied" ||
        update.status === "cancelled"
          ? liveNow(session)
          : undefined;
      const entry = Object.values(session.items).find(
        (item) => item.tool?.toolCallId === update.tool_call_id,
      );
      if (!entry) {
        const itemId = `tool-${update.tool_call_id}`;
        setItem(session, seq, itemId, () => ({
          itemId,
          seq,
          kind: "tool",
          text: "",
          complete: update.status === "completed",
          tool: {
            toolCallId: update.tool_call_id,
            tool: "tool",
            title: update.tool_call_id,
            kind: "other",
            status: update.status,
            outputPreview: update.output_preview,
            contentRef: update.content_ref,
            ...(update.citations === undefined ? {} : { citations: update.citations }),
            ...(finishedAt === undefined ? {} : { finishedAt }),
          },
        }));
        return;
      }
      session.items[entry.itemId] = {
        ...entry,
        complete: update.status === "completed",
        tool: {
          ...(entry.tool as ToolCallState),
          status: update.status,
          ...(update.output_preview === undefined ? {} : { outputPreview: update.output_preview }),
          ...(update.content_ref === undefined ? {} : { contentRef: update.content_ref }),
          ...(update.citations === undefined ? {} : { citations: update.citations }),
          ...(finishedAt === undefined ? {} : { finishedAt }),
        },
      };
      return;
    }
    case "model_call_started": {
      const { turn, index } = withCurrentTurn(session, `turn-${seq}`, seq);
      const existing = turn.calls.find((call) => call.callId === update.call_id);
      if (!existing) {
        replaceTurn(session, index, {
          ...turn,
          calls: [
            ...turn.calls,
            {
              callId: update.call_id,
              providerId: update.provider_id,
              modelId: update.model_id,
              protocol: update.protocol,
              finished: false,
            },
          ],
        });
      }
      return;
    }
    case "model_call_retrying": {
      const retry: ModelCallRetryState = {
        attempt: Number(update.attempt),
        ...(update.max_attempts === undefined
          ? {}
          : { maxAttempts: Number(update.max_attempts) }),
        delayMs: Number(update.delay_ms),
        reason: update.reason,
      };
      const index = session.turns.findIndex((turn) =>
        turn.calls.some((call) => call.callId === update.call_id),
      );
      if (index === -1) return;
      const turn = session.turns[index] as TurnRecord;
      replaceTurn(session, index, {
        ...turn,
        calls: turn.calls.map((call) =>
          call.callId === update.call_id ? { ...call, retry } : call,
        ),
      });
      return;
    }
    case "model_call_finished": {
      const index = session.turns.findIndex((turn) =>
        turn.calls.some((call) => call.callId === update.call_id),
      );
      if (index === -1) return;
      const turn = session.turns[index] as TurnRecord;
      replaceTurn(session, index, {
        ...turn,
        calls: turn.calls.map((call) =>
          call.callId === update.call_id
            ? {
                callId: call.callId,
                providerId: call.providerId,
                modelId: call.modelId,
                protocol: call.protocol,
                finished: true,
                stopReason: update.stop_reason,
                error: update.error,
                usage: update.usage,
              }
            : call,
        ),
      });
      return;
    }
    case "model_changed":
      session.modelRef = update.model_ref;
      return;
    case "compaction_started":
      session.compacting = { tokensBefore: update.tokens_before };
      return;
    case "compaction_completed":
      session.compacting = null;
      return;
    case "todo_updated":
      session.todo = update.items;
      return;
    case "safety_verdict": {
      let index = session.turns.findIndex((turn) => turn.turnId === update.turn_id);
      if (index === -1) index = adoptSyntheticTurn(session, update.turn_id, seq);
      const turn = session.turns[index];
      if (turn) {
        replaceTurn(session, index, { ...turn, safetyVerdicts: [...(turn.safetyVerdicts ?? []), update] });
      } else {
        session.turns.push({
          turnId: update.turn_id,
          calls: [],
          itemIds: [],
          safetyVerdicts: [update],
          startedSeq: seq,
        });
      }
      return;
    }
    case "routing_decided": {
      let index = session.turns.findIndex((turn) => turn.turnId === update.turn_id);
      if (index === -1) index = adoptSyntheticTurn(session, update.turn_id, seq);
      const isNote = update.cause !== "auto";
      if (index === -1) {
        session.turns.push({
          turnId: update.turn_id,
          calls: [],
          itemIds: [],
          ...(isNote ? { routingNotes: [update] } : { routing: update }),
          startedSeq: seq,
        });
        return;
      }
      const turn = session.turns[index] as TurnRecord;
      if (isNote) {
        const notes = [...(turn.routingNotes ?? []), update];
        replaceTurn(session, index, { ...turn, routingNotes: notes });
      } else {
        replaceTurn(session, index, { ...turn, routing: update });
      }
      return;
    }
    case "browser_step":
      if (!session.browserSteps.some((entry) => entry.seq === seq)) {
        session.browserSteps.push({ seq, step: update });
      }
      return;
    case "permission_requested":
      session.permissions[update.request_id] = {
        request: update,
        ...(session.currentTurnId === undefined ? {} : { turnId: session.currentTurnId }),
      };
      return;
    case "permission_resolved": {
      delete session.permissions[update.request_id];
      return;
    }
    case "changeset_applied": {
      if (session.changesets.some((entry) => entry.changesetId === update.changeset_id)) return;
      session.changesets.push({
        changesetId: update.changeset_id,
        ...(session.currentTurnId === undefined ? {} : { turnId: session.currentTurnId }),
        source: update.source,
        files: update.files,
        seq,
      });
      return;
    }
    case "subagent_started": {
      setItem(session, seq, `subagent-${update.child_session_id}`, () => ({
        itemId: `subagent-${update.child_session_id}`,
        seq,
        kind: "subagent",
        text: "",
        complete: false,
        subagent: {
          childSessionId: update.child_session_id,
          agent: update.agent,
          ...(update.version === undefined ? {} : { version: update.version }),
          task: update.task,
          status: "running",
          startedAt: update.started_ms ?? Date.now(),
        },
      }));
      return;
    }
    case "subagent_finished": {
      const itemId = `subagent-${update.child_session_id}`;
      const existing = session.items[itemId];
      if (existing?.subagent) {
        session.items[itemId] = {
          ...existing,
          complete: true,
          subagent: {
            ...existing.subagent,
            status: update.status,
            finishedAt: update.finished_ms ?? Date.now(),
            summaryItemId: update.summary_item_id,
          },
        };
        return;
      }
      // A history page can start after the started event.
      setItem(session, seq, itemId, () => ({
        itemId,
        seq,
        kind: "subagent",
        text: "",
        complete: true,
        subagent: {
          childSessionId: update.child_session_id,
          agent: "internal",
          task: "",
          status: update.status,
          startedAt: Date.now(),
          finishedAt: update.finished_ms ?? Date.now(),
          summaryItemId: update.summary_item_id,
        },
      }));
      return;
    }
    case "turn_completed": {
      const finishedAt = liveNow(session);
      let index = session.turns.findIndex((turn) => turn.turnId === update.turn_id);
      if (index === -1) {
        index = adoptSyntheticTurn(session, update.turn_id, seq);
      }
      if (index === -1) {
        session.turns.push({
          turnId: update.turn_id,
          calls: [],
          itemIds: [],
          startedSeq: seq,
          state: update.state,
          stopReason: update.stop_reason,
          error: update.error,
          ...(finishedAt === undefined ? {} : { finishedAt }),
        });
      } else {
        const turn = session.turns[index] as TurnRecord;
        replaceTurn(session, index, {
          ...turn,
          state: update.state,
          stopReason: update.stop_reason,
          error: update.error,
          ...(finishedAt === undefined ? {} : { finishedAt }),
        });
      }
      // Permission approvals are single use and expire with the turn.
      for (const [requestId, pending] of Object.entries(session.permissions)) {
        if (pending.turnId === undefined || pending.turnId === update.turn_id) {
          delete session.permissions[requestId];
        }
      }
      if (session.currentTurnId === update.turn_id) session.currentTurnId = undefined;
      return;
    }
    case "mode_changed":
    case "plan_proposed":
    case "plan_executed":
    case "spec_updated":
      applyPlanUpdate(session, seq, update);
      return;
    case "rewound":
      if (!session.rewinds.some((entry) => entry.seq === seq)) {
        session.rewinds = [...session.rewinds, { seq, update }]
          .sort((left, right) => left.seq - right.seq);
      }
      session.checkpointSeq = Math.max(session.checkpointSeq, seq);
      return;
    case "checkpoint_created":
      session.checkpointSeq = Math.max(session.checkpointSeq, seq);
      return;
    case "hook_ran":
      if (!session.hookRuns.some((entry) => entry.seq === seq)) {
        session.hookRuns.push({
          seq,
          ...(session.currentTurnId === undefined ? {} : { turnId: session.currentTurnId }),
          update,
        });
      }
      return;
    case "memory_updated":
      session.memorySeq = Math.max(session.memorySeq, seq);
      return;
    case "skill_activated":
      return;
    default:
      // Sub-agent cards and future update kinds still advance the sequence.
      return;
  }
}

function applyHistoryPage(
  session: SessionRecord,
  items: SessionItem[],
  preserveCurrent: boolean,
): void {
  const saved = preserveCurrent
    ? {
        currentTurnId: session.currentTurnId,
        modelRef: session.modelRef,
        todo: session.todo,
        compacting: session.compacting,
        permissions: session.permissions,
      }
    : null;
  const ordered = [...items].sort((left, right) => Number(left.seq) - Number(right.seq));
  const wasReplaying = session.replaying;
  session.replaying = true;
  try {
    for (const item of ordered) {
      applyUpdate(session, Number(item.seq), item.update);
    }
  } finally {
    session.replaying = wasReplaying;
  }
  sortSessionOrder(session);
  if (saved) {
    if (
      saved.currentTurnId === undefined ||
      session.turns.some((turn) => turn.turnId === saved.currentTurnId)
    ) {
      session.currentTurnId = saved.currentTurnId;
    }
    session.modelRef = saved.modelRef;
    session.todo = saved.todo;
    session.compacting = saved.compacting;
    session.permissions = saved.permissions;
  }
  const first = ordered[0];
  const last = ordered[ordered.length - 1];
  if (first) {
    session.oldestSeq =
      session.oldestSeq === undefined
        ? Number(first.seq)
        : Math.min(session.oldestSeq, Number(first.seq));
  }
  if (last) {
    const nextSeq = Number(last.seq) + 1;
    session.nextSeq = Math.max(session.nextSeq, nextSeq);
    for (const key of Object.keys(session.pending)) {
      if (Number(key) <= Number(last.seq)) delete session.pending[Number(key)];
    }
  }
}

interface PendingText {
  seq: number;
  itemId: string;
  text: string;
  reasoning: boolean;
}

export function createSessionStore() {
  const pendingText = new Map<string, Map<string, PendingText>>();
  let scheduled: ReturnType<typeof setTimeout> | null = null;

  return create<SessionStoreState>()((set, get) => {
    function mutate(sessionId: string, change: (session: SessionRecord) => void): void {
      set((state) => {
        const current = state.sessions[sessionId] ?? emptySession(sessionId);
        const next = cloneSession(current);
        change(next);
        return { sessions: { ...state.sessions, [sessionId]: next } };
      });
    }

    function advance(sessionId: string, seq: number, update: SessionUpdate): void {
      if (update.type !== "agent_message_chunk" && update.type !== "agent_reasoning_chunk") {
        // A later event (e.g. item_completed) may depend on text still waiting
        // for the animation frame; flush before applying it.
        get().flushStreaming(sessionId);
      }
      mutate(sessionId, (session) => {
        applyUpdate(session, seq, update);
        session.nextSeq = Math.max(session.nextSeq, seq + 1);
        delete session.pending[seq];
      });
    }

    function drainPending(sessionId: string): void {
      for (;;) {
        const session = get().sessions[sessionId];
        const buffered = session?.pending[session.nextSeq];
        if (!session || !buffered) return;
        advance(sessionId, session.nextSeq, buffered);
      }
    }

    async function resync(sessionId: string, load: SessionLoader): Promise<void> {
      if (get().sessions[sessionId]?.resyncing) return;
      mutate(sessionId, (session) => {
        session.resyncing = true;
      });
      try {
        for (;;) {
          const session = get().sessions[sessionId];
          if (!session) return;
          const page = await load(session.nextSeq - 1);
          for (const item of page.items) {
            const current = get().sessions[sessionId];
            if (!current || item.seq < current.nextSeq) continue;
            advance(sessionId, item.seq, item.update);
          }
          if (!page.next_after_seq) break;
        }
        drainPending(sessionId);
        // The host has no more history: apply whatever was buffered so the UI
        // does not stall forever on a permanently missing sequence.
        const remaining = get().sessions[sessionId];
        if (remaining) {
          const seqs = Object.keys(remaining.pending)
            .map(Number)
            .sort((left, right) => left - right);
          for (const seq of seqs) {
            const update = get().sessions[sessionId]?.pending[seq];
            if (update) advance(sessionId, seq, update);
          }
        }
      } catch (error) {
        mutate(sessionId, (session) => {
          session.loadError = error instanceof Error ? error.message : String(error);
        });
      } finally {
        mutate(sessionId, (session) => {
          session.resyncing = false;
        });
      }
    }

    function queueText(sessionId: string, seq: number, update: SessionUpdate): void {
      if (update.type !== "agent_message_chunk" && update.type !== "agent_reasoning_chunk") return;
      let sessionChunks = pendingText.get(sessionId);
      if (!sessionChunks) {
        sessionChunks = new Map();
        pendingText.set(sessionId, sessionChunks);
      }
      const existing = sessionChunks.get(update.item_id);
      if (existing) {
        existing.text += update.text;
      } else {
        sessionChunks.set(update.item_id, {
          seq,
          itemId: update.item_id,
          text: update.text,
          reasoning: update.type === "agent_reasoning_chunk",
        });
      }
      if (scheduled === null) {
        const flush = (): void => {
          scheduled = null;
          get().flushStreaming();
        };
        scheduled =
          typeof requestAnimationFrame === "function"
            ? (requestAnimationFrame(flush) as unknown as ReturnType<typeof setTimeout>)
            : setTimeout(flush, 16);
      }
    }

    // The newest chat page may not include the last mode change or a pending
    // plan. Read earlier plan events without expanding the paginated chat.
    async function loadPlanHistory(sessionId: string, load: HistoryLoader, first: SessionLoadResult) {
      let page = first;
      let previousCursor = Infinity;
      try {
        while (page.has_more_before) {
          const before = Math.min(...page.items.map((item) => item.seq));
          if (!Number.isFinite(before) || before >= previousCursor) throw new Error("Invalid history cursor");
          previousCursor = before;
          page = await load(before);
          if (!get().sessions[sessionId]) return;
          mutate(sessionId, (session) => {
            for (const item of page.items) applyPlanUpdate(session, item.seq, item.update);
          });
        }
      } catch {
        if (get().sessions[sessionId]) {
          mutate(sessionId, (session) => { session.planHistoryError = true; });
        }
      } finally {
        if (get().sessions[sessionId]) {
          mutate(sessionId, (session) => { session.loadingPlanHistory = false; });
        }
      }
    }

    return {
      sessions: {},

      markLoaded(sessionId, modelRef) {
        mutate(sessionId, (session) => {
          session.loaded = true;
          if (modelRef) session.modelRef = modelRef;
        });
      },

      ingest(sessionId, seq, update, load) {
        if (!get().sessions[sessionId]) mutate(sessionId, () => {});
        const session = get().sessions[sessionId] as SessionRecord;
        if (seq < session.nextSeq) return;
        if (update.type === "agent_message_chunk" || update.type === "agent_reasoning_chunk") {
          if (session.nextSeq === seq) {
            queueText(sessionId, seq, update);
            mutate(sessionId, (draft) => {
              draft.nextSeq = seq + 1;
            });
            drainPending(sessionId);
            const afterDrain = get().sessions[sessionId];
            if (afterDrain && Object.keys(afterDrain.pending).length > 0 && load) {
              void resync(sessionId, load);
            }
            return;
          }
        }
        if (seq === session.nextSeq) {
          advance(sessionId, seq, update);
          drainPending(sessionId);
          const current = get().sessions[sessionId];
          if (current && Object.keys(current.pending).length > 0 && load) {
            void resync(sessionId, load);
          }
          return;
        }
        mutate(sessionId, (draft) => {
          draft.pending[seq] = update;
        });
        if (load) void resync(sessionId, load);
      },

      async loadHistory(sessionId, load, includePlanning = false) {
        const session = get().sessions[sessionId];
        if (session?.loaded || session?.loading) return;
        mutate(sessionId, (draft) => {
          draft.loading = true;
        });
        try {
          const page = await load();
          mutate(sessionId, (draft) => {
            applyHistoryPage(draft, page.items, false);
            draft.loading = false;
            draft.loaded = true;
            draft.hasMoreBefore = page.has_more_before;
            draft.loadingPlanHistory = includePlanning && page.has_more_before;
            if (page.shared_vm) draft.sharedVm = true;
          });
          drainPending(sessionId);
          if (includePlanning && page.has_more_before) void loadPlanHistory(sessionId, load, page);
        } catch (error) {
          mutate(sessionId, (draft) => {
            draft.loading = false;
            draft.loadError = error instanceof Error ? error.message : String(error);
          });
        }
      },

      async loadMore(sessionId, load) {
        const session = get().sessions[sessionId];
        if (!session?.hasMoreBefore || session.loadingMore) return;
        if (session.oldestSeq === undefined) return;
        mutate(sessionId, (draft) => {
          draft.loadingMore = true;
        });
        try {
          const current = get().sessions[sessionId];
          if (!current || current.oldestSeq === undefined) return;
          const page = await load(current.oldestSeq);
          mutate(sessionId, (draft) => {
            applyHistoryPage(draft, page.items, true);
            draft.loadingMore = false;
            draft.hasMoreBefore = page.has_more_before;
          });
        } catch (error) {
          mutate(sessionId, (draft) => {
            draft.loadingMore = false;
            draft.loadError = error instanceof Error ? error.message : String(error);
          });
        }
      },

      recordFileRestore(sessionId, checkpointId, rescueId) {
        mutate(sessionId, (session) => {
          session.restoredFiles = { checkpointId, rescueId };
        });
      },

      forget(sessionId) {
        set((state) => {
          const sessions = { ...state.sessions };
          delete sessions[sessionId];
          return { sessions };
        });
      },

      flushStreaming(sessionId) {
        const entries = [...pendingText.entries()].filter(
          ([id]) => sessionId === undefined || id === sessionId,
        );
        if (entries.length === 0) return;
        for (const [id] of entries) pendingText.delete(id);
        set((state) => {
          const sessions = { ...state.sessions };
          for (const [id, chunks] of entries) {
            const current = sessions[id] ?? emptySession(id);
            const next = cloneSession(current);
            clearActiveCallRetry(next);
            for (const chunk of chunks.values()) {
              const existing = next.items[chunk.itemId];
              if (existing) {
                next.items[chunk.itemId] = { ...existing, text: existing.text + chunk.text };
              } else {
                setItem(next, chunk.seq, chunk.itemId, () => ({
                  itemId: chunk.itemId,
                  seq: chunk.seq,
                  kind: chunk.reasoning ? "reasoning" : "assistant",
                  text: chunk.text,
                  complete: false,
                }));
              }
            }
            sessions[id] = next;
          }
          return { sessions };
        });
      },

      setFallbackNotice(sessionId, notice) {
        set((state) => {
          const current = state.sessions[sessionId] ?? emptySession(sessionId);
          return {
            sessions: {
              ...state.sessions,
              [sessionId]: { ...current, fallbackNotice: notice },
            },
          };
        });
      },

      clearFallbackNotice(sessionId) {
        set((state) => {
          const current = state.sessions[sessionId];
          if (!current || current.fallbackNotice === undefined) return {};
          const { fallbackNotice: _removed, ...rest } = current;
          return {
            sessions: {
              ...state.sessions,
              [sessionId]: rest,
            },
          };
        });
      },
    };
  });
}

export const useSessionStore = createSessionStore();
export type SessionStore = ReturnType<typeof createSessionStore>;

export function isSessionStreaming(session: SessionRecord | undefined): boolean {
  return session?.currentTurnId !== undefined;
}

export function lastUserContent(session: SessionRecord, turnId: string): ContentBlock[] | null {
  const turn = session.turns.find((candidate) => candidate.turnId === turnId);
  if (!turn) return null;
  for (const itemId of turn.itemIds) {
    const item = session.items[itemId];
    if (item?.kind === "user" && item.content) return item.content;
  }
  return null;
}

export function safetyCounts(session: SessionRecord | undefined) {
  const counts = { allow: 0, block: 0 };
  for (const turn of session?.turns ?? []) {
    for (const entry of turn.safetyVerdicts ?? []) counts[entry.verdict]++;
  }
  return counts;
}

export function latestUsage(session: SessionRecord | undefined): TokenUsage | undefined {
  if (!session) return undefined;
  for (let turnIndex = session.turns.length - 1; turnIndex >= 0; turnIndex -= 1) {
    const turn = session.turns[turnIndex];
    if (!turn) continue;
    for (let callIndex = turn.calls.length - 1; callIndex >= 0; callIndex -= 1) {
      const call = turn.calls[callIndex];
      if (call?.usage) return call.usage;
    }
  }
  return undefined;
}

export function changesetsForTurn(
  changesets: readonly AppliedChangeSet[] | undefined,
  turnId: string,
): AppliedChangeSet[] {
  return changesets?.filter((entry) => entry.turnId === turnId) ?? [];
}

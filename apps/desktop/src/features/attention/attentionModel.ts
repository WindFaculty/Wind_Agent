import type {
  ApprovalEntry,
  LookAroundRefKind,
  LookAroundReport,
  OrchAttentionItem,
  OrchChange,
  OrchDispatch,
  OrchGate,
  OrchMessage,
  OrchOutcome,
  OrchRun,
  OrchTask,
  TriggerKind,
} from "../../generated/protocol";

/** At most this many (most recently updated) Runs are read for the inbox. */
export const MAX_ATTENTION_RUNS = 20;
/** At most this many recent coordinator decisions are shown. */
export const MAX_COORDINATOR_DECISIONS = 20;

/** Everything the inbox needs from one Run (snapshot + live `orch/update`). */
export interface RunSnapshot {
  run: OrchRun;
  tasks: Record<string, OrchTask>;
  dispatches: Record<string, OrchDispatch>;
  gates: Record<string, OrchGate>;
  messages: OrchMessage[];
}

export function approvalDispatchId(entry: ApprovalEntry): string | undefined {
  const value = entry.dispatch_id;
  return typeof value === "string" && value.trim().length > 0 ? value : undefined;
}

/** `true` when the approval entry belongs to an orchestration worker. */
export function isOrchApproval(entry: ApprovalEntry): boolean {
  return approvalDispatchId(entry) !== undefined;
}

export function snapshotFromDetail(
  detail: {
    run: OrchRun;
    tasks: OrchTask[];
    dispatches: OrchDispatch[];
    gates: OrchGate[];
  },
  messages: OrchMessage[],
): RunSnapshot {
  return {
    run: detail.run,
    tasks: Object.fromEntries(detail.tasks.map((task) => [task.id, task])),
    dispatches: Object.fromEntries(detail.dispatches.map((dispatch) => [dispatch.id, dispatch])),
    gates: Object.fromEntries(detail.gates.map((gate) => [gate.id, gate])),
    messages,
  };
}

/** Upserts one `orch/update` change into a Run snapshot (pure, idempotent). */
export function applyChangeToSnapshot(
  snapshot: RunSnapshot,
  change: OrchChange,
): RunSnapshot | undefined {
  switch (change.type) {
    case "run_upserted":
      return change.run.id === snapshot.run.id ? { ...snapshot, run: change.run } : undefined;
    case "task_upserted":
      return change.task.run_id === snapshot.run.id
        ? { ...snapshot, tasks: { ...snapshot.tasks, [change.task.id]: change.task } }
        : undefined;
    case "dispatch_upserted":
      return change.dispatch.run_id === snapshot.run.id
        ? {
            ...snapshot,
            dispatches: { ...snapshot.dispatches, [change.dispatch.id]: change.dispatch },
          }
        : undefined;
    case "message_added": {
      const message = change.message;
      if (message.run_id !== snapshot.run.id) return undefined;
      const exists = snapshot.messages.some((item) => item.id === message.id);
      const messages = exists
        ? snapshot.messages.map((item) => (item.id === message.id ? message : item))
        : [...snapshot.messages, message];
      return { ...snapshot, messages };
    }
    case "gate_upserted":
      return change.gate.run_id === snapshot.run.id
        ? { ...snapshot, gates: { ...snapshot.gates, [change.gate.id]: change.gate } }
        : undefined;
    default:
      return undefined;
  }
}

/**
 * Mirrors the host stuck condition (`lifecycle::detect_stuck`): no task is
 * runnable (`ready`/`dispatched`), no dispatch is active, and at least one
 * task is still waiting (`pending`/`blocked`).
 */
export function isRunStuck(snapshot: RunSnapshot): boolean {
  const tasks = Object.values(snapshot.tasks);
  const dispatches = Object.values(snapshot.dispatches);
  const hasRunnableTask = tasks.some(
    (task) => task.state === "ready" || task.state === "dispatched",
  );
  const hasActiveDispatch = dispatches.some(
    (dispatch) => dispatch.state === "pending" || dispatch.state === "dispatched",
  );
  const hasWaitingTask = tasks.some(
    (task) => task.state === "pending" || task.state === "blocked",
  );
  return !hasRunnableTask && !hasActiveDispatch && hasWaitingTask;
}

/** The question body without the trailing `Options:` block (for display). */
export function questionText(body: string): string {
  const index = body.indexOf("\n\nOptions:\n");
  return index === -1 ? body : body.slice(0, index);
}

/** Parses the `Options:\n- a\n- b` block that `orch_ask` appends to a question. */
export function parseQuestionOptions(body: string): string[] {
  const match = /(?:^|\n)Options:\n([\s\S]*)$/.exec(body);
  if (!match) return [];
  const options: string[] = [];
  for (const line of match[1]!.split("\n")) {
    const trimmed = line.trim();
    if (trimmed.startsWith("- ")) {
      const option = trimmed.slice(2).trim();
      if (option) options.push(option);
    } else if (trimmed !== "") {
      break;
    }
  }
  return options;
}

export interface ParsedApprovalBody {
  category?: string;
  action?: string;
  humanOnly: boolean;
  scopeReason?: string;
}

/** Extracts the structured header lines of the host's `approval` mail body. */
export function parseApprovalBody(body: string): ParsedApprovalBody {
  const result: ParsedApprovalBody = { humanOnly: false };
  for (const line of body.split("\n")) {
    if (line.startsWith("category: ")) {
      result.category = line.slice("category: ".length).trim();
    } else if (line.startsWith("action: ")) {
      result.action = line.slice("action: ".length).trim();
    } else if (line.startsWith("scope: ")) {
      const scope = line.slice("scope: ".length).trim();
      if (scope.startsWith("human_only")) {
        result.humanOnly = true;
        const reason = /\(([^)]*)\)/.exec(scope);
        if (reason?.[1]) result.scopeReason = reason[1];
      }
    }
  }
  return result;
}

/** Maps an approval `answer` body to the decision it records. */
export function parseDecisionFromAnswer(body: string): "allow" | "deny" | undefined {
  const trimmed = body.trimStart().toLowerCase();
  if (trimmed.startsWith("approval granted")) return "allow";
  if (trimmed.startsWith("approval denied")) return "deny";
  return undefined;
}

export interface AttentionItemBase {
  key: string;
  runId: string;
  runObjective: string;
  createdAt: number;
  taskId?: string;
  taskTitle?: string;
  dispatchId?: string;
  workerAgent?: string;
}

export type GateAttentionItem = AttentionItemBase & { kind: "gate"; gate: OrchGate };
export type QuestionAttentionItem = AttentionItemBase & {
  kind: "question";
  message: OrchMessage;
  options: string[];
};
export type ApprovalAttentionItem = AttentionItemBase & {
  kind: "approval";
  entry: ApprovalEntry;
  /** The host `approval` mail whose id `orch/message.reply` answers. */
  message: OrchMessage;
  /** Category/action/scope parsed from the approval mail body. */
  category: string;
  action?: string;
  humanOnly: boolean;
  scopeReason?: string;
};
export type StuckAttentionItem = AttentionItemBase & { kind: "stuck"; message: OrchMessage };

export type AttentionItem =
  | GateAttentionItem
  | QuestionAttentionItem
  | ApprovalAttentionItem
  | StuckAttentionItem;

export interface AttentionGroups {
  gate: GateAttentionItem[];
  question: QuestionAttentionItem[];
  approval: ApprovalAttentionItem[];
  stuck: StuckAttentionItem[];
}

export function groupAttentionItems(items: AttentionItem[]): AttentionGroups {
  const groups: AttentionGroups = { gate: [], question: [], approval: [], stuck: [] };
  for (const item of items) {
    if (item.kind === "gate") groups.gate.push(item);
    else if (item.kind === "question") groups.question.push(item);
    else if (item.kind === "approval") groups.approval.push(item);
    else groups.stuck.push(item);
  }
  return groups;
}

/** Thread roots that already received an `answer` (first answer wins). */
export function answeredThreads(messages: OrchMessage[]): Set<string> {
  const roots = new Set<string>();
  for (const message of messages) {
    if (message.kind === "answer" && message.thread_id) roots.add(message.thread_id);
  }
  return roots;
}

function workerTask(
  snapshot: RunSnapshot | undefined,
  dispatchId: string | undefined,
): { dispatch?: OrchDispatch; task?: OrchTask } {
  if (!snapshot || !dispatchId) return {};
  const dispatch = snapshot.dispatches[dispatchId];
  if (!dispatch) return {};
  return { dispatch, task: snapshot.tasks[dispatch.task_id] };
}

/** Latest unanswered host `approval` mail of one dispatch. */
export function latestUnansweredApproval(
  messages: OrchMessage[],
  dispatchId: string,
  answered: Set<string>,
): OrchMessage | undefined {
  return messages
    .filter(
      (message) =>
        message.kind === "approval" &&
        message.from === "system" &&
        message.dispatch_id === dispatchId &&
        !answered.has(message.id),
    )
    .sort(
      (left, right) => left.created_ms - right.created_ms || left.id.localeCompare(right.id),
    )
    .at(-1);
}

/**
 * Builds the pending "Cần bạn" items from the Run snapshots and the pending
 * orchestration approvals (`approvals/list` entries with a `dispatch_id`):
 * pending gates, unanswered worker questions, pending approvals, and the
 * stuck mail of Runs that are currently stuck. Sorted oldest first.
 */
export function buildAttentionItems(
  snapshots: Record<string, RunSnapshot>,
  approvals: ApprovalEntry[],
): AttentionItem[] {
  const items: AttentionItem[] = [];
  for (const snapshot of Object.values(snapshots)) {
    const run = snapshot.run;
    for (const gate of Object.values(snapshot.gates)) {
      if (gate.state !== "pending") continue;
      const task = snapshot.tasks[gate.task_id];
      items.push({
        kind: "gate",
        key: `gate:${gate.id}`,
        runId: run.id,
        runObjective: run.objective,
        createdAt: gate.created_ms,
        taskId: gate.task_id,
        ...(task ? { taskTitle: task.title } : {}),
        gate,
      });
    }
    const answered = answeredThreads(snapshot.messages);
    for (const message of snapshot.messages) {
      if (message.kind !== "question" || !message.from.startsWith("agent:")) continue;
      const root = message.thread_id ?? message.id;
      if (answered.has(root)) continue;
      const { dispatch, task } = workerTask(snapshot, message.dispatch_id);
      items.push({
        kind: "question",
        key: `question:${message.id}`,
        runId: run.id,
        runObjective: run.objective,
        createdAt: message.created_ms,
        ...(dispatch ? { dispatchId: dispatch.id } : {}),
        ...(task ? { taskId: task.id, taskTitle: task.title } : {}),
        workerAgent: message.from.slice("agent:".length),
        message,
        options: parseQuestionOptions(message.body),
      });
    }
    if (isRunStuck(snapshot)) {
      const stuck = snapshot.messages
        .filter((message) => message.kind === "stuck" && message.from === "system")
        .sort(
          (left, right) =>
            left.created_ms - right.created_ms || left.id.localeCompare(right.id),
        )
        .at(-1);
      if (stuck) {
        items.push({
          kind: "stuck",
          key: `stuck:${run.id}`,
          runId: run.id,
          runObjective: run.objective,
          createdAt: stuck.created_ms,
          message: stuck,
        });
      }
    }
  }
  for (const entry of approvals) {
    const dispatchId = approvalDispatchId(entry);
    if (!dispatchId) continue;
    const snapshot = snapshots[entry.run_id];
    if (!snapshot) continue;
    const answered = answeredThreads(snapshot.messages);
    const mail = latestUnansweredApproval(snapshot.messages, dispatchId, answered);
    if (!mail) continue;
    const parsed = parseApprovalBody(mail.body);
    const { dispatch, task } = workerTask(snapshot, dispatchId);
    items.push({
      kind: "approval",
      key: `approval:${mail.id}`,
      runId: entry.run_id,
      runObjective: snapshot.run.objective,
      createdAt: mail.created_ms,
      dispatchId,
      ...(task ? { taskId: task.id, taskTitle: task.title } : {}),
      ...(dispatch ? { workerAgent: dispatch.worker.agent } : {}),
      entry,
      message: mail,
      category: parsed.category ?? entry.category,
      ...(parsed.action ? { action: parsed.action } : {}),
      humanOnly: parsed.humanOnly,
      ...(parsed.scopeReason ? { scopeReason: parsed.scopeReason } : {}),
    });
  }
  return items.sort(
    (left, right) => left.createdAt - right.createdAt || left.key.localeCompare(right.key),
  );
}

export interface CoordinatorDecision {
  key: string;
  runId: string;
  runObjective: string;
  taskId?: string;
  taskTitle?: string;
  dispatchId?: string;
  category?: string;
  action?: string;
  decision: "allow" | "deny";
  approval: OrchMessage;
  answer: OrchMessage;
  decidedAt: number;
}

/**
 * Recent decisions the coordinator made on its own (Q7): an `approval` mail
 * (`from = system`) whose thread answer came from the coordinator tool
 * (`from = "coordinator"`), including judge-blocked and denied ones. Answers
 * sent by a human (`from = "human"`) are not included.
 */
export function coordinatorDecisions(
  snapshots: Record<string, RunSnapshot>,
): CoordinatorDecision[] {
  const decisions: CoordinatorDecision[] = [];
  for (const snapshot of Object.values(snapshots)) {
    const answersByThread = new Map<string, OrchMessage>();
    for (const message of snapshot.messages) {
      if (message.kind !== "answer" || message.from !== "coordinator" || !message.thread_id) {
        continue;
      }
      const existing = answersByThread.get(message.thread_id);
      if (!existing || message.created_ms < existing.created_ms) {
        answersByThread.set(message.thread_id, message);
      }
    }
    for (const approval of snapshot.messages) {
      if (approval.kind !== "approval" || approval.from !== "system") continue;
      const answer = answersByThread.get(approval.id);
      if (!answer) continue;
      const parsed = parseApprovalBody(approval.body);
      const { dispatch, task } = workerTask(snapshot, approval.dispatch_id);
      decisions.push({
        key: `decision:${approval.id}`,
        runId: snapshot.run.id,
        runObjective: snapshot.run.objective,
        ...(dispatch ? { dispatchId: dispatch.id } : {}),
        ...(task ? { taskId: task.id, taskTitle: task.title } : {}),
        ...(parsed.category ? { category: parsed.category } : {}),
        ...(parsed.action ? { action: parsed.action } : {}),
        decision: parseDecisionFromAnswer(answer.body) ?? "deny",
        approval,
        answer,
        decidedAt: answer.created_ms,
      });
    }
  }
  return decisions
    .sort((left, right) => right.decidedAt - left.decidedAt || left.key.localeCompare(right.key))
    .slice(0, MAX_COORDINATOR_DECISIONS);
}

/** PH21: one read-only suggestion surfaced in the attention inbox. */
export interface SuggestionAttentionItem {
  kind: "suggestion";
  key: string;
  reportId: string;
  createdAt: number;
  title: string;
  detail: string;
  refKind?: LookAroundRefKind;
  refId?: string;
  url?: string;
}

/**
 * Flattens non-dismissed `ok` Look around reports into read-only suggestion
 * items, newest report first. Nothing here can be executed or approved.
 */
export function buildSuggestionItems(reports: LookAroundReport[]): SuggestionAttentionItem[] {
  const items: SuggestionAttentionItem[] = [];
  const sorted = [...reports]
    .filter((report) => report.status === "ok" && report.dismissed_ms === undefined)
    .sort(
      (left, right) =>
        right.created_ms - left.created_ms || left.id.localeCompare(right.id),
    );
  for (const report of sorted) {
    const suggestions = report.suggestions ?? [];
    suggestions.forEach((suggestion, index) => {
      items.push({
        kind: "suggestion",
        key: `suggestion:${report.id}:${index}`,
        reportId: report.id,
        createdAt: report.created_ms,
        title: suggestion.title,
        detail: suggestion.detail,
        ...(suggestion.ref_kind ? { refKind: suggestion.ref_kind } : {}),
        ...(suggestion.ref_id ? { refId: suggestion.ref_id } : {}),
        ...(suggestion.url ? { url: suggestion.url } : {}),
      });
    });
  }
  return items.slice(0, 40);
}

/** Trigger/CI-fix result item (new additive inbox kind). */
export interface TriggerResultAttentionItem {
  kind: "trigger_result";
  key: string;
  id: string;
  runId: string;
  workspaceId: string;
  triggerId: string;
  triggerName: string;
  triggerKind: TriggerKind;
  eventId: string;
  eventType: string;
  repo: string;
  prNumber?: number;
  checkId?: string;
  eventTitle: string;
  outcome: OrchOutcome;
  summary: string;
  changesetId?: string;
  worktreeId?: string;
  createdAt: number;
  updatedAt: number;
}

/**
 * Maps persisted backend attention items into active (non-dismissed) inbox
 * entries, newest first. The host deduplicates one item per trigger Run.
 */
export function buildTriggerResultItems(
  items: readonly OrchAttentionItem[],
): TriggerResultAttentionItem[] {
  return items
    .filter((item) => item.kind === "trigger_result" && item.dismissed_ms === undefined)
    .sort(
      (left, right) =>
        right.created_ms - left.created_ms ||
        right.updated_ms - left.updated_ms ||
        left.id.localeCompare(right.id),
    )
    .map((item) => ({
      kind: "trigger_result",
      key: `trigger_result:${item.id}`,
      id: item.id,
      runId: item.run_id,
      workspaceId: item.workspace_id,
      triggerId: item.trigger_id,
      triggerName: item.trigger_name,
      triggerKind: item.trigger_kind,
      eventId: item.event_id,
      eventType: item.event_type,
      repo: item.repo,
      ...(item.pr_number === undefined ? {} : { prNumber: Number(item.pr_number) }),
      ...(item.check_id === undefined ? {} : { checkId: item.check_id }),
      eventTitle: item.event_title,
      outcome: item.outcome,
      summary: item.summary,
      ...(item.changeset_id === undefined ? {} : { changesetId: item.changeset_id }),
      ...(item.worktree_id === undefined ? {} : { worktreeId: item.worktree_id }),
      createdAt: Number(item.created_ms),
      updatedAt: Number(item.updated_ms),
    }));
}

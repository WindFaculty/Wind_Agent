/**
 * Plans carried out by workers. Callers change workers, gates and messages;
 * `commit` then derives the state of tasks and of the run, starts what can
 * start and publishes exactly what differs from what was published before, so
 * that a snapshot plus the events always equals a later snapshot.
 */
import type {
  Approval,
  OrchestrationEvent,
  OrchestrationGate,
  OrchestrationMessage,
  OrchestrationRun,
  OrchestrationRunner,
  OrchestrationTask,
  OrchestrationTaskState,
  OrchestrationWorker,
  OrchestrationWorkerState,
  WorkerLogEntry,
  WorkerPlace,
} from "../../generated/types";
import type { Clock } from "../clock";
import type { EventBus } from "../events";
import { fail, invalid } from "../fail";
import { newestFirst, pageSize } from "../page";
import type { Handlers } from "../server";
import type { Store } from "../state";
import { currentSetting } from "./setting";
import { SHARED_NAME } from "./vm";

const TICK_MS = 2500;
/** Share of its todo list a worker finishes in one tick. */
const STEP = 0.05;
const MAX_WORKERS = 4;
const COST_PER_CALL = 0.02;

export interface PlanRecord {
  run: OrchestrationRun;
  /** Plan order; a top level step comes before its sub-tasks. */
  tasks: OrchestrationTask[];
  gates: OrchestrationGate[];
  messages: OrchestrationMessage[];
  plan_path?: string;
  logs: Map<string, WorkerLogEntry[]>;
  /** What each worker says it is doing, one entry per part of its work. */
  todos: Map<string, string[]>;
}

type Workers = OrchestrationWorkerState;
const PAUSABLE: ReadonlySet<Workers> = new Set(["starting", "running"]);
const BUSY: ReadonlySet<Workers> = new Set([...PAUSABLE, "pausing"]);
const OPEN: ReadonlySet<Workers> = new Set([
  "queued",
  "starting",
  "running",
  "waiting_user",
  "pausing",
  "paused",
]);
const RESTARTABLE: ReadonlySet<Workers> = new Set(["failed", "stopped", "abandoned"]);

const round = (share: number): number => Math.round(share * 100) / 100;

function stateOfWorker(worker: OrchestrationWorker | undefined): OrchestrationTaskState {
  switch (worker?.state) {
    case "succeeded":
      return "completed";
    case "failed":
      return "failed";
    case undefined:
    case "queued":
    case "stopped":
    case "abandoned":
      return "ready";
    default:
      return "running";
  }
}

export class Orchestration {
  /** Last published form of every run, task and worker. */
  private readonly published = new Map<string, string>();
  private ticking = false;

  constructor(
    private readonly clock: Clock,
    private readonly bus: EventBus,
    private readonly store: Store,
  ) {
    store.onApprovalResolved((approval) => this.decided(approval));
  }

  /** Takes the seeded plans as already known and lets their workers go on. */
  start(): void {
    for (const record of this.store.plans.values()) {
      this.derive(record);
      this.changes(record);
    }
    this.schedule();
  }

  plan(runId: string): PlanRecord {
    return this.store.plans.get(runId) ?? fail("not_found", "Không tìm thấy lần điều phối.");
  }

  worker(workerId: string) {
    for (const record of this.store.plans.values()) {
      for (const task of record.tasks) {
        const worker = task.workers.find((entry) => entry.worker_id === workerId);
        if (worker) return { record, task, worker };
      }
    }
    return fail("not_found", "Không tìm thấy worker.");
  }

  log(record: PlanRecord, workerId: string, text: string): void {
    const entry = { at_ms: this.store.now(), text };
    record.logs.set(workerId, [...(record.logs.get(workerId) ?? []), entry]);
    this.publish(record, { type: "worker.logged", data: { worker_id: workerId, entry } });
  }

  post(record: PlanRecord, fields: Omit<OrchestrationMessage, "message_id" | "created_ms">) {
    const message = { message_id: this.store.id("msg"), created_ms: this.store.now(), ...fields };
    record.messages.push(message);
    this.publish(record, { type: "message.added", data: message });
    return message;
  }

  resolveGate(gateId: string, resolution: string): OrchestrationGate {
    for (const record of this.store.plans.values()) {
      const gate = record.gates.find((entry) => entry.gate_id === gateId);
      if (!gate) continue;
      if (gate.state !== "pending") {
        fail("invalid_state", "Cổng này đã được trả lời.", { state: gate.state });
      }
      Object.assign(gate, { state: "resolved", resolution, resolved_ms: this.store.now() });
      this.publish(record, { type: "gate.updated", data: gate });
      this.commit(record);
      return gate;
    }
    return fail("not_found", "Không tìm thấy cổng.");
  }

  /** Puts a worker in a final state and withdraws what it was asking for. */
  end(record: PlanRecord, worker: OrchestrationWorker, state: Workers, activity: string): void {
    const approval = worker.approval_id && this.store.approvals.get(worker.approval_id);
    worker.state = state;
    worker.activity = activity;
    worker.finished_ms = this.store.now();
    delete worker.approval_id;
    this.log(record, worker.worker_id, activity);
    if (approval && approval.state === "pending") {
      this.store.resolveApproval(approval, "cancelled");
    }
  }

  /** A new attempt at the task of `from`; omitted fields are those of `from`. */
  replace(
    record: PlanRecord,
    task: OrchestrationTask,
    from: OrchestrationWorker,
    change: Partial<Pick<OrchestrationWorker, "runner" | "model_ref" | "place">>,
  ): OrchestrationWorker {
    const { title, runner, model_ref, place, spec } = from;
    const next: OrchestrationWorker = {
      worker_id: this.store.id("wrk"),
      task_id: task.task_id,
      title,
      runner,
      model_ref,
      place,
      spec,
      state: "queued",
      activity: "Chờ tới lượt",
      calls: 0,
      usage: { input_tokens: 0, output_tokens: 0, reasoning_tokens: 0, cached_tokens: 0 },
      cost_usd: "0.00",
      files: [],
      ...change,
    };
    task.workers.push(next);
    const todos = record.todos.get(from.worker_id);
    if (todos) record.todos.set(next.worker_id, todos);
    return next;
  }

  commit(record: PlanRecord): void {
    this.derive(record);
    this.launch(record);
    this.derive(record);
    const changed = this.changes(record);
    if (changed.length > 0) {
      record.run.updated_ms = this.store.now();
      this.published.set(record.run.run_id, JSON.stringify(record.run));
      for (const event of changed) {
        // The run goes last, with the time of this change.
        if (event.type !== "run.updated") this.publish(record, event);
      }
      this.publish(record, { type: "run.updated", data: record.run });
    }
    this.schedule();
  }

  /** The host restarted: nothing is known about workers that were running. */
  interruptAll(): void {
    for (const record of this.store.plans.values()) {
      for (const worker of this.workers(record)) {
        if (worker.state === "pausing") this.park(record, worker);
        else if (BUSY.has(worker.state)) {
          worker.state = "uncertain";
          worker.activity = "Không rõ kết quả sau khi host khởi động lại";
        }
      }
      this.commit(record);
    }
  }

  private publish(record: PlanRecord, event: OrchestrationEvent): void {
    this.bus.publish(`orchestration:${record.run.run_id}`, event);
    // Counts of running workers show on the workspace list.
    this.store.onWorkspaceTouched(record.run.workspace_id);
  }

  private workers(record: PlanRecord): OrchestrationWorker[] {
    return record.tasks.flatMap((task) => task.workers);
  }

  private derive(record: PlanRecord): void {
    const now = this.store.now();
    const children = (parent: OrchestrationTask) =>
      record.tasks.filter((task) => task.parent_id === parent.task_id);
    const done = (id: string) =>
      record.tasks.find((task) => task.task_id === id)?.state === "completed";
    const apply = (
      task: OrchestrationTask,
      state: OrchestrationTaskState,
      progress: number,
      startedMs: number | undefined,
    ) => {
      task.state = state === "ready" && !task.deps.every(done) ? "pending" : state;
      task.progress = state === "completed" ? 1 : round(progress);
      if (startedMs !== undefined) task.started_ms = startedMs;
      if (task.state === "completed" || task.state === "failed") task.finished_ms ??= now;
      else delete task.finished_ms;
    };
    // Sub-tasks come after their step, and steps depend only on earlier steps.
    const steps = record.tasks.filter((task) => !task.parent_id);
    for (const step of steps) {
      for (const task of children(step)) {
        const worker = task.workers.at(-1);
        apply(task, stateOfWorker(worker), worker?.progress ?? 0, task.workers[0]?.started_ms);
      }
      const parts = children(step);
      if (parts.length === 0) continue;
      const states = parts.map((task) => task.state);
      const state = states.every((s) => s === "completed")
        ? "completed"
        : states.includes("running")
          ? "running"
          : states.includes("failed")
            ? "failed"
            : states.includes("completed")
              ? "running"
              : "ready";
      const started = parts.flatMap((task) => task.started_ms ?? []);
      const progress = parts.reduce((sum, task) => sum + (task.progress ?? 0), 0) / parts.length;
      apply(step, state, progress, started.length > 0 ? Math.min(...started) : undefined);
    }

    const { run } = record;
    const workers = this.workers(record);
    const finished = steps.every((task) => task.state === "completed");
    run.progress = round(
      steps.reduce((sum, task) => sum + (task.progress ?? 0), 0) / (steps.length || 1),
    );
    run.state = finished
      ? "completed"
      : workers.some((worker) => worker.state === "waiting_user") ||
          record.gates.some((gate) => gate.state === "pending" && this.gateBlocks(record, gate))
        ? "waiting_user"
        : steps.some((task) => task.state === "failed") &&
            !workers.some((worker) => BUSY.has(worker.state))
          ? "failed"
          : workers.some((worker) => worker.started_ms !== undefined)
            ? "running"
            : "idle";
    const started = workers.flatMap((worker) => worker.started_ms ?? []);
    if (started.length > 0) run.started_ms = Math.min(...started);
    if (finished) run.finished_ms ??= now;
    else delete run.finished_ms;
  }

  /** A gate waits for the user once its task could otherwise start. */
  private gateBlocks(record: PlanRecord, gate: OrchestrationGate): boolean {
    return record.tasks.find((task) => task.task_id === gate.task_id)?.state === "ready";
  }

  private launch(record: PlanRecord): void {
    let free = MAX_WORKERS - this.workers(record).filter((w) => BUSY.has(w.state)).length;
    for (const task of record.tasks) {
      const worker = task.workers.at(-1);
      if (free <= 0) return;
      if (worker?.state !== "queued" || task.state !== "ready") continue;
      if (record.gates.some((g) => g.state === "pending" && g.task_id === task.task_id)) continue;
      worker.state = "starting";
      worker.activity = "Đang khởi động";
      worker.started_ms = this.store.now();
      this.log(record, worker.worker_id, "Nhận việc");
      free -= 1;
    }
  }

  /** What differs from the last published form, which it then replaces. */
  private changes(record: PlanRecord) {
    const events: OrchestrationEvent[] = [];
    const differs = (key: string, value: unknown): boolean => {
      const text = JSON.stringify(value);
      if (this.published.get(key) === text) return false;
      this.published.set(key, text);
      return true;
    };
    for (const task of record.tasks) {
      for (const worker of task.workers) {
        if (differs(worker.worker_id, worker)) {
          events.push({ type: "worker.updated", data: worker });
        }
      }
      const { workers: _, ...fields } = task;
      if (differs(task.task_id, fields)) events.push({ type: "task.updated", data: task });
    }
    if (differs(record.run.run_id, record.run)) {
      events.push({ type: "run.updated", data: record.run });
    }
    return events;
  }

  private schedule(): void {
    if (this.ticking) return;
    const busy = [...this.store.plans.values()].some((record) =>
      this.workers(record).some((worker) => BUSY.has(worker.state)),
    );
    if (!busy) return;
    this.ticking = true;
    this.clock.schedule(TICK_MS, () => {
      this.ticking = false;
      for (const record of this.store.plans.values()) {
        for (const worker of this.workers(record)) this.advance(record, worker);
        this.commit(record);
      }
    });
  }

  /** The step a pausing worker was in is over. */
  private park(record: PlanRecord, worker: OrchestrationWorker): void {
    worker.state = "paused";
    worker.activity = "Tạm dừng theo yêu cầu của bạn";
    this.log(record, worker.worker_id, "Đã tạm dừng");
  }

  private advance(record: PlanRecord, worker: OrchestrationWorker): void {
    if (worker.state === "pausing") {
      this.park(record, worker);
      return;
    }
    if (worker.state === "starting") {
      worker.state = "running";
      worker.progress ??= 0;
    } else if (worker.state !== "running") return;
    else {
      worker.progress = round(Math.min(1, (worker.progress ?? 0) + STEP));
      worker.calls += 1;
      worker.usage.input_tokens += 3000;
      worker.usage.output_tokens += 300;
      worker.cost_usd = (Number(worker.cost_usd) + COST_PER_CALL).toFixed(2);
      const at = this.store.now();
      this.store.recordUsage({
        call_id: this.store.id("call"),
        provider_id: worker.model_ref.provider_id,
        model_id: worker.model_ref.model_id,
        caller: { kind: "worker", name: worker.title },
        ...(worker.session_id !== undefined && { session_id: worker.session_id }),
        attempts: [worker.model_ref],
        started_ms: at,
        ended_ms: at,
        duration_ms: 0,
        usage: { input_tokens: 3000, output_tokens: 300, reasoning_tokens: 0, cached_tokens: 0 },
        cost_usd: COST_PER_CALL.toFixed(2),
        ok: true,
      });
    }
    if (worker.progress === 1) {
      this.end(record, worker, "succeeded", "Đã nộp kết quả");
      this.post(record, {
        worker_id: worker.worker_id,
        kind: "worker_done",
        from: `agent:${worker.worker_id}`,
        to: "@all",
        subject: `Xong: ${worker.title}`,
        body: "Đã nộp kết quả.",
      });
      return;
    }
    const todos = record.todos.get(worker.worker_id) ?? [worker.title];
    const activity = todos[Math.floor((worker.progress ?? 0) * todos.length)] ?? worker.title;
    if (activity !== worker.activity) {
      worker.activity = activity;
      this.log(record, worker.worker_id, activity);
    }
  }

  private decided(approval: Approval): void {
    const workerId = approval.source.worker_id;
    if (!workerId || (approval.state !== "allowed" && approval.state !== "denied")) return;
    const { record, worker } = this.worker(workerId);
    if (worker.state !== "waiting_user" || worker.approval_id !== approval.approval_id) return;
    delete worker.approval_id;
    worker.state = "running";
    const allowed = approval.state === "allowed";
    this.log(record, workerId, allowed ? "Bạn đã cho phép" : "Bạn từ chối, làm theo cách khác");
    this.commit(record);
  }
}

/** Checks that the worker is in one of `states` before a command changes it. */
function requireState(worker: OrchestrationWorker, states: ReadonlySet<Workers>): void {
  if (!states.has(worker.state)) {
    fail("invalid_state", "Worker không ở trạng thái cho phép việc này.", { state: worker.state });
  }
}

/** Retrying and reassigning replace the latest attempt of a task only. */
function requireLatest(task: OrchestrationTask, worker: OrchestrationWorker): void {
  if (task.workers.at(-1) !== worker) {
    fail("invalid_state", "Worker này đã được thay bằng worker khác.", { state: worker.state });
  }
}

/** Only the built-in runner works in a VM, and only in the shared one. */
function nextPlace(
  worker: OrchestrationWorker,
  runner: string,
  place: WorkerPlace | undefined,
): WorkerPlace {
  const inside = runner === "internal";
  if (place === undefined) return inside ? worker.place : { type: "host" };
  if (place.type === "host") return place;
  const refuse = (reason: string) => fail("unsupported", reason, { field: "place" });
  if (place.vm_id !== SHARED_NAME) refuse("Worker chỉ chạy được trong máy ảo dùng chung.");
  if (!inside) {
    refuse("Trong máy ảo chỉ chạy được worker nội bộ; hãy chọn trình chạy nội bộ.");
  }
  return place;
}

export const orchestrationHandlers = {
  "orchestration.run.list": (params, { host }) =>
    newestFirst(
      [...host.store.plans.values()]
        .map((record) => record.run)
        .filter((run) => !params.workspace_id || run.workspace_id === params.workspace_id),
      (run) => [run.created_ms, run.run_id],
      params,
    ),
  "orchestration.run.get": ({ run_id }, { host }) => {
    const { run, tasks, gates, plan_path } = host.orchestration.plan(run_id);
    return {
      run,
      tasks,
      gates,
      ...(plan_path !== undefined && { plan_path }),
      watermark: host.bus.watermark(`orchestration:${run_id}`),
    };
  },
  "orchestration.task.list": ({ run_id, state }, { host }) => ({
    items: host.orchestration.plan(run_id).tasks.filter((task) => !state || task.state === state),
    watermark: host.bus.watermark(`orchestration:${run_id}`),
  }),
  "orchestration.worker.stop": ({ worker_id }, { host }) => {
    const { record, worker } = host.orchestration.worker(worker_id);
    requireState(worker, OPEN);
    host.orchestration.end(record, worker, "stopped", "Bạn đã dừng");
    host.orchestration.commit(record);
    return worker;
  },
  "orchestration.worker.retry": ({ worker_id }, { host }) => {
    const { record, task, worker } = host.orchestration.worker(worker_id);
    requireState(worker, RESTARTABLE);
    requireLatest(task, worker);
    const next = host.orchestration.replace(record, task, worker, {});
    host.orchestration.commit(record);
    return next;
  },
  "orchestration.worker.abandon": ({ worker_id }, { host }) => {
    const { record, worker } = host.orchestration.worker(worker_id);
    requireState(worker, new Set(["uncertain", "starting", "stopping"]));
    host.orchestration.end(record, worker, "abandoned", "Đã bỏ worker không rõ kết quả");
    host.orchestration.commit(record);
    return worker;
  },
  "orchestration.worker.pause": ({ worker_id }, { host }) => {
    const { record, worker } = host.orchestration.worker(worker_id);
    if (worker.runner !== "internal") {
      fail("invalid_state", "Chỉ worker nội bộ mới tạm dừng được.", { state: worker.state });
    }
    requireState(worker, PAUSABLE);
    worker.state = "pausing";
    worker.activity = "Đang dừng sau bước đang làm";
    host.orchestration.log(record, worker_id, "Bạn tạm dừng");
    host.orchestration.commit(record);
    return worker;
  },
  "orchestration.worker.resume": ({ worker_id }, { host }) => {
    const { record, worker } = host.orchestration.worker(worker_id);
    requireState(worker, new Set(["pausing", "paused"]));
    worker.state = "running";
    worker.activity = "Tiếp tục công việc";
    host.orchestration.log(record, worker_id, "Bạn cho tiếp tục");
    host.orchestration.commit(record);
    return worker;
  },
  "orchestration.runner.list": (_, { host }) => {
    const setting = currentSetting(host.store);
    const externalOff = !setting.orchestration.external_workers_enabled;
    const enabled = (names: string[]) =>
      setting.external_agents.items.find((entry) => names.includes(entry.agent))?.enabled ?? true;
    const external = (runner: string, name: string, names: string[]) => {
      const reason = externalOff
        ? "Trình chạy ngoài đang bị tắt trong cài đặt."
        : !enabled(names)
          ? "Đang bị tắt trong cài đặt."
          : undefined;
      return { runner, name, available: reason === undefined, ...(reason && { reason }) };
    };
    const items: OrchestrationRunner[] = [
      { runner: "internal", name: "Agent nội bộ", available: true },
      external("codex", "Codex", ["codex", "codex-acp"]),
      external("claude_code", "Claude Code", ["claude_code", "claude-agent-acp", "claude-acp", "claude"]),
    ];
    const seen = new Set(items.map((item) => item.runner));
    for (const config of setting.acp_agents.items) {
      const runner = `acp:${config.name}`;
      if (seen.has(runner)) continue;
      seen.add(runner);
      const id = config.id?.trim() || config.name;
      items.push(external(runner, config.name, [id, config.name, runner]));
    }
    return { items };
  },
  "orchestration.worker.reassign": ({ worker_id, runner, model_ref, place }, { host }) => {
    const { record, task, worker } = host.orchestration.worker(worker_id);
    requireState(worker, new Set([...OPEN, ...RESTARTABLE]));
    requireLatest(task, worker);
    if (runner !== undefined && !runner.trim()) invalid("runner", "Thiếu trình chạy.");
    const at = nextPlace(worker, runner?.trim() ?? worker.runner, place);
    if (OPEN.has(worker.state)) {
      host.orchestration.end(record, worker, "stopped", "Giao lại cho worker khác");
    }
    const next = host.orchestration.replace(record, task, worker, {
      ...(runner !== undefined && { runner }),
      ...(model_ref !== undefined && { model_ref }),
      place: at,
    });
    host.orchestration.commit(record);
    return next;
  },
  "orchestration.worker.log.list": ({ worker_id, cursor, limit }, { host }) => {
    const { record } = host.orchestration.worker(worker_id);
    const entries = record.logs.get(worker_id) ?? [];
    const end = cursor === undefined ? entries.length : Number(cursor);
    if (!Number.isInteger(end) || end < 0 || end > entries.length) {
      invalid("cursor", "Cursor không hợp lệ.");
    }
    const start = Math.max(0, end - pageSize(limit));
    return {
      items: entries.slice(start, end),
      ...(start > 0 && { next_cursor: String(start) }),
      watermark: host.bus.watermark(`orchestration:${record.run.run_id}`),
    };
  },
  "orchestration.gate.resolve": ({ gate_id, resolution }, { host }) => {
    if (!resolution.trim()) invalid("resolution", "Câu trả lời đang để trống.");
    return host.orchestration.resolveGate(gate_id, resolution);
  },
  "orchestration.message.reply": ({ message_id, body }, { host }) => {
    if (!body.trim()) invalid("body", "Câu trả lời đang để trống.");
    for (const record of host.store.plans.values()) {
      const question = record.messages.find((message) => message.message_id === message_id);
      if (!question) continue;
      if (question.kind !== "question") {
        fail("invalid_state", "Chỉ trả lời được tin hỏi.", { state: question.kind });
      }
      return host.orchestration.post(record, {
        ...(question.worker_id !== undefined && { worker_id: question.worker_id }),
        kind: "answer",
        from: "human",
        to: question.worker_id ? `worker:${question.worker_id}` : "@all",
        subject: `Trả lời: ${question.subject}`,
        body,
        thread_id: question.thread_id ?? question.message_id,
      });
    }
    return fail("not_found", "Không tìm thấy tin nhắn.");
  },
  "orchestration.message.list": ({ run_id }, { host }) => ({
    items: host.orchestration.plan(run_id).messages,
    watermark: host.bus.watermark(`orchestration:${run_id}`),
  }),
} satisfies Handlers;

/**
 * Rules every v4 host must keep, written against the public client. They check
 * no wording of answers and no timing, only invariants, so that the mock and a
 * real host with a local fake model both run them.
 */
import { describe, expect, test } from "bun:test";

import {
  applyOrchestrationEvent,
  applySessionEvent,
  createClient,
  isApiError,
  orchestrationView,
  sessionView,
  type Approval,
  type Client,
  type MethodName,
  type ModelRef,
  type NotificationEvent,
  type OrchestrationView,
  type OrchestrationWorker,
  type SessionEvent,
  type SessionsEvent,
  type SessionView,
  type TurnState,
} from "../../src";
import type {
  Connection,
  RequestMessage,
  ResponseMessage,
  Transport,
} from "../../src/transport";
import { assistantScenarios } from "./suite/assistant";
import { companyScenarios } from "./suite/company";
import { vmScenarios } from "./suite/vm";
import type { ErrorCode, Topic, Watermark } from "../../src";
import { workspaceScenarios } from "./suite/workspace";
import { fileScenarios } from "./suite/file";
import { changeScenarios } from "./suite/change";
import { noteScenarios } from "./suite/note";
import { checkpointScenarios } from "./suite/checkpoint";
import { gitScenarios } from "./suite/git";
import { extensionScenarios } from "./suite/extension";
import { memoryScenarios } from "./suite/memory";
import { modelScenarios } from "./suite/model";
import { settingScenarios } from "./suite/setting";
import { codeScenarios } from "./suite/code";
import { browserScenarios } from "./suite/browser";
import { overviewScenarios } from "./suite/overview";
import { orchestrationScenarios } from "./suite/orchestration";
import { runScenarios } from "./suite/run";

/** What the fake model of a real host has to react to. */
export const PROMPTS = {
  /** Answers with text in several pieces and ends. */
  chat: "Chạy test giúp mình",
  /** Streams long enough to be cancelled or steered. */
  slow: "Làm việc này thật kỹ",
  /** Calls one tool that needs approval, then ends. */
  approval: "Đẩy nhánh lên remote",
} as const;

/** Prompt that makes the fake coordinator give a worker a task that fails. */
export const WORKER_FAIL_PROMPT = "Giao việc nhập dữ liệu";

/**
 * `orchestration`: the workspace has a run with at least two workers that stay
 * running long enough to be paused and reassigned.
 */
export type ContractNeed = keyof typeof PROMPTS | "orchestration" | "checkpoint" | "run";

export interface ContractHost {
  transport: Transport;
  workspaceId: string;
  modelRef: ModelRef;
  /** Stops the host and starts it again on the same profile; the client reconnects. */
  restart(): Promise<void>;
  cleanup(): void | Promise<void>;
}

export type OpenHost = (need?: ContractNeed) => Promise<ContractHost>;

const CLIENT = { name: "contract", version: "1" };
const ENDED: ReadonlySet<TurnState> = new Set(["completed", "cancelled", "failed", "interrupted"]);
const NEXT: Record<TurnState, TurnState[]> = {
  queued: ["running", "cancelling", "cancelled", "failed", "interrupted"],
  running: ["running", "cancelling", "cancelled", "completed", "failed", "interrupted"],
  cancelling: ["cancelling", "cancelled"],
  cancelled: [],
  completed: [],
  failed: [],
  interrupted: ["queued"],
};

export async function until(condition: () => boolean, label: string): Promise<void> {
  const end = Date.now() + 10_000;
  while (!condition()) {
    if (Date.now() > end) throw new Error(`Chờ quá lâu: ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 2));
  }
}

/** Waits for an item that `predicate` finds among the items collected so far. */
export async function waitFor<T>(
  items: readonly T[],
  predicate: (item: T) => boolean,
  label: string,
): Promise<T> {
  await until(() => items.some(predicate), label);
  for (const item of items) {
    if (predicate(item)) return item;
  }
  throw new Error(`Không có ${label}`);
}

/** Calls that must fail with `code`; returns the error for its details. */
export async function failure(
  run: () => Promise<unknown>,
  code: ErrorCode,
): Promise<import("../../src").ApiError> {
  try {
    await run();
  } catch (error) {
    if (isApiError(error, code)) return error;
    if (error instanceof Error) throw new Error(`Mong lỗi ${code}, nhận: ${error.message}`);
    throw error;
  }
  throw new Error(`Mong lỗi ${code} nhưng lệnh thành công.`);
}

/** A subscription of one topic that keeps the events for waits and checks. */
export async function watch<T extends { type: string; data: unknown }>(
  api: Client,
  topic: Topic,
  since: Watermark,
  onResync: () => Promise<Watermark>,
): Promise<{ events: T[]; wait(predicate: (event: T) => boolean, label: string): Promise<T> }> {
  const events: T[] = [];
  await api.event.subscribe(
    [{ topic, since }],
    (event) => {
      events.push(event as unknown as T);
    },
    { onResync },
  );
  return {
    events,
    wait: (predicate, label) => waitFor(events, predicate, label),
  };
}

/** A transport that the test can cut, as a lost connection would. */
function cuttable(inner: Transport): { transport: Transport; cut(): void } {
  let cut = (): void => undefined;
  return {
    cut: () => cut(),
    transport: {
      async open(handlers) {
        let open = true;
        const connection = await inner.open({
          onMessage: (message) => {
            if (open) handlers.onMessage(message);
          },
          onClose: (reason) => {
            if (open) handlers.onClose(reason);
          },
        });
        cut = () => {
          open = false;
          connection.close();
          handlers.onClose("cut");
        };
        return connection;
      },
    },
  };
}

/** Speaks the wire protocol, for the rules the client hides. */
async function rawConnection(transport: Transport) {
  const answers = new Map<number, ResponseMessage>();
  let id = 0;
  const connection: Connection = await transport.open({
    onMessage: (message) => {
      if (!("method" in message)) answers.set(message.id, message);
    },
    onClose: () => undefined,
  });
  const call = async (
    method: string,
    params: unknown,
    requestId?: string,
  ): Promise<ResponseMessage> => {
    const message: RequestMessage = {
      jsonrpc: "2.0",
      id: (id += 1),
      method,
      params,
      ...(requestId !== undefined && { request_id: requestId }),
    };
    connection.send(message);
    await until(() => answers.has(message.id), method);
    return answers.get(message.id) as ResponseMessage;
  };
  await call("system.handshake", { api_version: 4, client: CLIENT });
  return { call, close: () => connection.close() };
}

export interface Context {
  api: Client;
  host: ContractHost;
  cut(): void;
}

async function using(
  open: OpenHost,
  need: ContractNeed | undefined,
  run: (context: Context) => Promise<void>,
): Promise<void> {
  const host = await open(need);
  const line = cuttable(host.transport);
  const api = createClient(line.transport, { reconnect: { initialMs: 2, maxMs: 10 } });
  try {
    await api.connect({ client: CLIENT });
    await run({ api, host, cut: line.cut });
  } finally {
    api.close();
    await host.cleanup();
  }
}

export async function newSession({ api, host }: Context): Promise<string> {
  const { session } = await api.session.create({
    workspace_id: host.workspaceId,
    model_ref: host.modelRef,
  });
  return session.session_id;
}

/** A screen on one session: a snapshot kept up to date by its events. */
async function follow({ api }: Context, sessionId: string) {
  const snapshot = await api.session.get({ session_id: sessionId });
  const screen = {
    view: sessionView(snapshot) as SessionView,
    events: [] as (SessionEvent & { seq: number })[],
    resyncs: 0,
    states(turnId: string): TurnState[] {
      return screen.events.flatMap((event) =>
        event.type === "turn.updated" && event.data.turn_id === turnId ? [event.data.state] : [],
      );
    },
    async ended(turnId: string): Promise<TurnState> {
      await until(() => screen.states(turnId).some((state) => ENDED.has(state)), "lượt kết thúc");
      return screen.states(turnId).at(-1) as TurnState;
    },
  };
  await api.event.subscribe(
    [{ topic: `session:${sessionId}`, since: snapshot.watermark }],
    (event) => {
      screen.events.push(event);
      screen.view = applySessionEvent(screen.view, event);
    },
    {
      onResync: async () => {
        screen.resyncs += 1;
        const fresh = await api.session.get({ session_id: sessionId });
        screen.view = sessionView(fresh);
        return fresh.watermark;
      },
    },
  );
  return screen;
}

export const say = (api: Client, session_id: string, text: string) =>
  api.turn.start({ session_id, content: [{ type: "text", text }] });

/** The history part of a view, which a new snapshot must reproduce. */
const history = ({ session, items, turns, todos }: SessionView) => ({
  session,
  items,
  turns,
  todos,
});

async function matchesHost({ api }: Context, view: SessionView): Promise<void> {
  const fresh = await api.session.get({ session_id: view.session.session_id });
  expect(history(view)).toEqual(history(sessionView(fresh)));
}

export interface Scenario {
  name: string;
  needs: MethodName[];
  host?: ContractNeed;
  run(context: Context): Promise<void>;
}

const notificationScenario: Scenario = {
  name: "thông báo: chờ duyệt, trả lời, đã đọc",
  needs: ["approval.decide", "notification.list", "notification.read"],
  host: "approval",
  async run(context) {
    const { api } = context;
    const session = await newSession(context);
    const screen = await follow(context, session);
    const before = await api.notification.list({});
    const events: NotificationEvent[] = [];
    await api.event.subscribe(
      [{ topic: "notification", since: before.watermark }],
      (event) => events.push(event),
      { onResync: async () => (await api.notification.list({})).watermark },
    );
    const { turn } = await say(api, session, PROMPTS.approval);
    await until(() => events.length > 0, "thông báo chờ duyệt");
    const [added] = events as [NotificationEvent];
    expect(added).toMatchObject({
      type: "notification.added",
      data: {
        level: "action_needed",
        read: false,
        resolved: false,
        target: { type: "approval", session_id: session },
      },
    });
    const listed = await api.notification.list({});
    expect(listed.items[0]).toEqual(added.data);
    expect(listed.unread_count).toBe(before.unread_count + 1);

    const target = added.data.target as { approval_id: string };
    await api.approval.decide({ approval_id: target.approval_id, decision: "deny" });
    expect(await screen.ended(turn.turn_id)).toBe("completed");
    await until(() => events.length > 1, "thông báo đã xử lý");
    expect(events[1]).toMatchObject({
      type: "notification.updated",
      data: { notification_id: added.data.notification_id, resolved: true, read: false },
    });

    const { notification_id } = added.data;
    const read = await api.notification.read({ notification_ids: [notification_id] });
    expect(read.unread_count).toBe(before.unread_count);
    // Reading twice, or something that is gone, is not an error.
    await api.notification.read({ notification_ids: [notification_id, "ntf_khong_co"] });
    await until(() => events.length > 2, "thông báo đã đọc");
    expect(events[2]?.data).toMatchObject({ notification_id, read: true, resolved: true });
    const unread = await api.notification.list({ only_unread: true });
    expect(unread.items.map((item) => item.notification_id)).not.toContain(notification_id);
    expect(events).toHaveLength(3);
  },
};

function approvalScenario(decision: "allow" | "deny"): Scenario {
  return {
    name: `duyệt quyền: ${decision === "allow" ? "cho phép" : "từ chối"}`,
    needs: ["session.create", "session.get", "turn.start", "approval.list", "approval.decide"],
    host: "approval",
    async run(context) {
      const { api } = context;
      const session = await newSession(context);
      const screen = await follow(context, session);
      const waiting: Approval[] = [];
      const resolved: Approval[] = [];
      const { watermark } = await api.approval.list({ session_id: session });
      await api.event.subscribe(
        [{ topic: "approval", since: watermark }],
        (event) => {
          if (event.data.source.session_id !== session) return;
          (event.type === "approval.requested" ? waiting : resolved).push(event.data);
        },
        { onResync: async () => (await api.approval.list({ session_id: session })).watermark },
      );
      const { turn } = await say(api, session, PROMPTS.approval);
      await until(() => waiting.length > 0, "yêu cầu duyệt");
      const approval_id = (waiting[0] as Approval).approval_id;
      await api.approval.decide({ approval_id, decision });
      expect(await screen.ended(turn.turn_id)).toBe("completed");
      const state = decision === "allow" ? "allowed" : "denied";
      await until(() => resolved.length > 0, "kết quả duyệt");
      expect(resolved[0]).toMatchObject({ approval_id, state });
      const statuses = screen.view.items.flatMap((item) =>
        item.body.type === "tool_call" ? [item.body.status] : [],
      );
      expect(statuses).toContain(decision === "allow" ? "completed" : "denied");
      await expect(api.approval.decide({ approval_id, decision })).rejects.toMatchObject({
        code: "approval_expired",
      });
      await matchesHost(context, screen.view);
    },
  };
}

const ACTIVE: ReadonlySet<string> = new Set([
  "queued",
  "starting",
  "running",
  "waiting_user",
  "pausing",
  "paused",
]);

const workersOf = (view: OrchestrationView): OrchestrationWorker[] =>
  view.tasks.flatMap((task) => task.workers);

/** A management screen on the newest run of the workspace that has running workers. */
async function followRun({ api, host }: Context) {
  const { items } = await api.orchestration.run.list({ workspace_id: host.workspaceId });
  for (const { run_id } of items) {
    const snapshot = await api.orchestration.run.get({ run_id });
    const running = workersOf(snapshot).filter((worker) => worker.state === "running");
    if (running.length < 2) continue;
    const screen = {
      run_id,
      view: orchestrationView(snapshot),
      running,
      resyncs: 0,
      worker(id: string): OrchestrationWorker {
        const found = workersOf(screen.view).find((worker) => worker.worker_id === id);
        if (!found) throw new Error(`không có worker ${id}`);
        return found;
      },
      /** The events so far must rebuild what the host answers now. */
      async matchesHost(): Promise<void> {
        const end = Date.now() + 10_000;
        for (;;) {
          const fresh = orchestrationView(await api.orchestration.run.get({ run_id }));
          if (Bun.deepEquals(screen.view, fresh) || Date.now() > end) {
            expect(screen.view).toEqual(fresh);
            return;
          }
          await new Promise((resolve) => setTimeout(resolve, 5));
        }
      },
    };
    await api.event.subscribe(
      [{ topic: `orchestration:${run_id}`, since: snapshot.watermark }],
      (event) => (screen.view = applyOrchestrationEvent(screen.view, event)),
      {
        onResync: async () => {
          screen.resyncs += 1;
          const fresh = await api.orchestration.run.get({ run_id });
          screen.view = orchestrationView(fresh);
          return fresh.watermark;
        },
      },
    );
    return screen;
  }
  throw new Error("host không có lần điều phối nào đang chạy hai worker");
}

const SCENARIOS: Scenario[] = [
  ...workspaceScenarios,
  ...fileScenarios,
  ...changeScenarios,
  ...noteScenarios,
  ...checkpointScenarios,
  ...gitScenarios,
  ...codeScenarios,
  ...browserScenarios,
  ...modelScenarios,
  ...settingScenarios,
  ...overviewScenarios,
  ...orchestrationScenarios,
  ...runScenarios,
  ...extensionScenarios,
  ...memoryScenarios,
  {
    name: "điều phối: tạm dừng, tiếp tục, giao lại",
    needs: [
      "orchestration.run.list",
      "orchestration.run.get",
      "orchestration.worker.pause",
      "orchestration.worker.resume",
      "orchestration.worker.reassign",
    ],
    host: "orchestration",
    async run(context) {
      const screen = await followRun(context);
      const { worker } = context.api.orchestration;
      // Only the built-in runner can pause.
      const first = screen.running.find((entry) => entry.runner === "internal");
      const second = screen.running.find((entry) => entry !== first);
      if (!first || !second) throw new Error("không có worker nội bộ đang chạy");
      const worker_id = first.worker_id;

      expect((await worker.pause({ worker_id })).state).toBe("pausing");
      await until(() => screen.worker(worker_id).state === "paused", "tạm dừng");
      await expect(worker.pause({ worker_id })).rejects.toMatchObject({ code: "invalid_state" });
      await worker.resume({ worker_id });
      await until(() => screen.worker(worker_id).state === "running", "tiếp tục");

      for (const refused of [
        { place: { type: "vm", vm_id: "may-khac" } },
        { runner: "codex", place: { type: "vm", vm_id: "default" } },
      ] as const) {
        await expect(
          worker.reassign({ worker_id: second.worker_id, ...refused }),
        ).rejects.toMatchObject({ code: "unsupported", details: { field: "place" } });
      }

      const model_ref = { provider_id: first.model_ref.provider_id, model_id: "other-model" };
      const next = await worker.reassign({ worker_id: second.worker_id, model_ref });
      expect(next).toMatchObject({ task_id: second.task_id, runner: second.runner, model_ref });
      expect(next.worker_id).not.toBe(second.worker_id);
      await until(
        () =>
          workersOf(screen.view).some((w) => w.worker_id === next.worker_id) &&
          !ACTIVE.has(screen.worker(second.worker_id).state),
        "giao lại",
      );
      await expect(worker.resume({ worker_id: second.worker_id })).rejects.toMatchObject({
        code: "invalid_state",
      });
      expect(screen.resyncs).toBe(0);
    },
  },
  {
    name: "điều phối: ảnh chụp cũ cộng sự kiện bằng ảnh chụp mới",
    needs: ["orchestration.run.list", "orchestration.run.get", "orchestration.worker.stop"],
    host: "orchestration",
    async run(context) {
      const screen = await followRun(context);
      const { worker } = context.api.orchestration;
      const started = screen.view;
      // Let the workers make some progress of their own first.
      await until(() => screen.view !== started, "tiến độ của worker");
      await screen.matchesHost();
      // Stopping everything ends the changes, so the comparison is stable.
      const stopped = new Set<string>();
      for (;;) {
        const next = workersOf(screen.view).find(
          (w) => ACTIVE.has(w.state) && !stopped.has(w.worker_id),
        );
        if (!next) break;
        stopped.add(next.worker_id);
        await worker.stop({ worker_id: next.worker_id }).catch((error: unknown) => {
          // It can finish on its own while the command is on the way.
          if (!isApiError(error, "invalid_state")) throw error;
        });
      }
      await screen.matchesHost();
      expect(screen.resyncs).toBe(0);
    },
  },
  {
    name: "bắt tay và supports",
    needs: [],
    async run({ api }) {
      const host = await api.connect({ client: CLIENT });
      expect(api.status).toBe("connected");
      expect(host.api_version).toBe(4);
      expect(host.methods).toContain("system.handshake");
      expect(new Set(host.methods).size).toBe(host.methods.length);
      for (const method of host.methods) expect(api.supports(method as MethodName)).toBe(true);
      expect(api.supports("no.such.method" as MethodName)).toBe(false);
    },
  },
  {
    name: "method không có và tham số sai",
    needs: ["session.list"],
    async run({ api, host }) {
      const raw = await rawConnection(host.transport);
      const unknown = await raw.call("no.such.method", {});
      expect(unknown.error?.data.code).toBe("unsupported");
      const code = async (params: unknown) =>
        (await raw.call("session.list", params)).error?.data.code;
      // A field the contract does not have, then one of the wrong type.
      expect(await code({ workspace_id: host.workspaceId, extra: true })).toBe("invalid_params");
      expect(await code({ workspace_id: 1 })).toBe("invalid_params");
      raw.close();
      const refused = await api.session
        .list({ workspace_id: host.workspaceId, cursor: "không hợp lệ" })
        .catch((error: unknown) => error);
      expect(isApiError(refused, "invalid_params")).toBe(true);
    },
  },
  {
    name: "tạo, đổi tên, model, mode và xóa phiên",
    needs: [
      "session.create",
      "session.list",
      "session.get",
      "session.rename",
      "session.config.set",
      "session.mode.set",
      "session.delete",
    ],
    async run(context) {
      const { api, host } = context;
      const workspace_id = host.workspaceId;
      const events: SessionsEvent[] = [];
      const { watermark } = await api.session.list({ workspace_id });
      await api.event.subscribe(
        [{ topic: "sessions", since: watermark }],
        (event) => events.push(event),
        { onResync: async () => (await api.session.list({ workspace_id })).watermark },
      );
      const session_id = await newSession(context);
      const listed = async () =>
        (await api.session.list({ workspace_id, limit: 200 })).items.find(
          (session) => session.session_id === session_id,
        );
      expect(await listed()).toBeDefined();

      const model_ref = { provider_id: host.modelRef.provider_id, model_id: "other-model" };
      expect((await api.session.rename({ session_id, title: "Tên mới" })).title).toBe("Tên mới");
      expect(
        await api.session.config.set({ session_id, model_ref, permission: "auto" }),
      ).toMatchObject({ model_ref, permission: "auto" });
      expect((await api.session.mode.set({ session_id, mode: "plan" })).mode).toBe("plan");
      expect(await listed()).toMatchObject({ title: "Tên mới", model_ref, mode: "plan" });

      await api.session.delete({ session_id });
      expect(await listed()).toBeUndefined();
      await expect(api.session.get({ session_id })).rejects.toMatchObject({ code: "not_found" });
      await until(() => events.some((event) => event.type === "session.deleted"), "session.deleted");
      const mine = events.filter((event) => event.data.session_id === session_id);
      expect(mine[0]?.type).toBe("session.created");
      expect(mine.at(-1)?.type).toBe("session.deleted");
      expect(mine.some((event) => event.type === "session.updated")).toBe(true);
    },
  },
  {
    name: "tin đầu đặt tên cho phiên chưa có tên",
    needs: ["session.create", "session.get", "session.rename", "turn.start"],
    async run(context) {
      const { api } = context;
      const title = async (session_id: string) =>
        (await api.session.get({ session_id })).session.title;

      const unnamed = await newSession(context);
      expect(await title(unnamed)).toBeUndefined();
      const screen = await follow(context, unnamed);
      const first = await say(api, unnamed, PROMPTS.chat);
      expect(await title(unnamed)).toBe(PROMPTS.chat);
      expect(await screen.ended(first.turn.turn_id)).toBe("completed");

      const named = await newSession(context);
      await api.session.rename({ session_id: named, title: "Tên đã đặt" });
      const other = await follow(context, named);
      const second = await say(api, named, PROMPTS.chat);
      expect(await other.ended(second.turn.turn_id)).toBe("completed");
      expect(await title(named)).toBe("Tên đã đặt");
    },
  },
  {
    name: "một lượt: trạng thái hợp lệ, chữ tới dần, ảnh chụp cũ cộng sự kiện bằng ảnh chụp mới",
    needs: ["session.create", "session.get", "turn.start"],
    async run(context) {
      const session = await newSession(context);
      const screen = await follow(context, session);
      const { turn } = await say(context.api, session, PROMPTS.chat);
      expect(await screen.ended(turn.turn_id)).toBe("completed");

      let previous: TurnState | undefined;
      for (const state of screen.states(turn.turn_id)) {
        if (previous) expect(NEXT[previous]).toContain(state);
        previous = state;
      }
      expect(screen.events.some((event) => event.type === "item.text")).toBe(true);
      const answer = screen.view.items.find((item) => item.body.type === "assistant_message");
      expect(answer?.body).toMatchObject({ text: expect.stringMatching(/\S/) });
      const seqs = screen.events.map((event) => event.seq);
      expect(seqs).toEqual(seqs.map((_, index) => (seqs[0] ?? 0) + index));
      expect(screen.resyncs).toBe(0);
      await until(() => !screen.view.session.active_turn_id, "phiên rảnh");
      await matchesHost(context, screen.view);
    },
  },
  {
    name: "hủy lượt",
    needs: ["session.create", "session.get", "turn.start", "turn.cancel"],
    async run(context) {
      const session = await newSession(context);
      const screen = await follow(context, session);
      const { turn } = await say(context.api, session, PROMPTS.slow);
      await until(() => screen.states(turn.turn_id).includes("running"), "lượt chạy");
      await context.api.turn.cancel({ session_id: session, turn_id: turn.turn_id });
      expect(await screen.ended(turn.turn_id)).toBe("cancelled");
      await until(() => !screen.view.session.active_turn_id, "phiên rảnh");
      expect(screen.view.items.every((item) => item.complete)).toBe(true);
      await matchesHost(context, screen.view);
    },
  },
  {
    name: "chỉ đường lượt",
    needs: ["session.create", "session.get", "turn.start", "turn.steer"],
    async run(context) {
      const session = await newSession(context);
      const screen = await follow(context, session);
      const { turn } = await say(context.api, session, PROMPTS.slow);
      await until(() => screen.states(turn.turn_id).includes("running"), "lượt chạy");
      const steer = () =>
        context.api.turn.steer({
          session_id: session,
          turn_id: turn.turn_id,
          content: [{ type: "text", text: "Thêm test nữa" }],
        });
      expect((await steer()).accepted).toBe(true);
      expect(await screen.ended(turn.turn_id)).toBe("completed");
      expect(screen.view.items.filter((item) => item.body.type === "user_message")).toHaveLength(2);
      expect((await steer()).accepted).toBe(false);
    },
  },
  approvalScenario("allow"),
  approvalScenario("deny"),
  notificationScenario,
  {
    name: "phân trang lịch sử và danh sách phiên không trùng, không sót",
    needs: ["session.create", "session.get", "session.list", "turn.start"],
    async run(context) {
      const { api, host } = context;
      const session_id = await newSession(context);
      const screen = await follow(context, session_id);
      for (let round = 0; round < 2; round += 1) {
        const { turn } = await say(api, session_id, PROMPTS.chat);
        await screen.ended(turn.turn_id);
        await until(() => !screen.view.session.active_turn_id, "phiên rảnh");
      }
      const all = (await api.session.get({ session_id, limit: 200 })).items;
      let paged: typeof all = [];
      let cursor: string | undefined;
      do {
        const page = await api.session.get({ session_id, limit: 2, ...(cursor && { cursor }) });
        expect(page.items.length).toBeLessThanOrEqual(2);
        paged = [...page.items, ...paged];
        cursor = page.next_cursor;
      } while (cursor);
      expect(paged).toEqual(all);

      const created: string[] = [];
      for (let index = 0; index < 5; index += 1) created.push(await newSession(context));
      const listed: string[] = [];
      do {
        const page = await api.session.list({
          workspace_id: host.workspaceId,
          limit: 2,
          ...(cursor && { cursor }),
        });
        listed.push(...page.items.map((session) => session.session_id));
        cursor = page.next_cursor;
      } while (cursor);
      expect(new Set(listed).size).toBe(listed.length);
      for (const id of [session_id, ...created]) expect(listed).toContain(id);
    },
  },
  {
    name: "gửi lại cùng request_id không làm hai lần",
    needs: ["session.create", "session.list", "session.get", "turn.start"],
    async run({ api, host }) {
      const params = { workspace_id: host.workspaceId, model_ref: host.modelRef };
      const create = async () => {
        const raw = await rawConnection(host.transport);
        const answer = await raw.call("session.create", params, "0b0e6c2e-contract-create");
        raw.close();
        return answer.result as { session: { session_id: string } };
      };
      const first = await create();
      // The second send comes on a new connection, as after a reconnect.
      expect(await create()).toEqual(first);
      const { session_id } = first.session;
      const { items } = await api.session.list({ workspace_id: host.workspaceId, limit: 200 });
      expect(items.filter((session) => session.session_id === session_id)).toHaveLength(1);

      const raw = await rawConnection(host.transport);
      const start = () =>
        raw.call(
          "turn.start",
          { session_id, content: [{ type: "text", text: PROMPTS.chat }] },
          "0b0e6c2e-contract-turn",
        );
      expect((await start()).result).toEqual((await start()).result as object);
      expect((await api.session.get({ session_id })).turns).toHaveLength(1);
      raw.close();
    },
  },
  {
    name: "nối lại rồi nhận tiếp sự kiện không mất, không trùng",
    needs: ["session.create", "session.get", "turn.start"],
    async run(context) {
      const session = await newSession(context);
      const screen = await follow(context, session);
      const { turn } = await say(context.api, session, PROMPTS.chat);
      await until(() => screen.events.length >= 3, "vài sự kiện đầu");
      context.cut();
      expect(context.api.status).toBe("reconnecting");
      expect(await screen.ended(turn.turn_id)).toBe("completed");
      await until(() => !screen.view.session.active_turn_id, "phiên rảnh");
      const seqs = screen.events.map((event) => event.seq);
      expect(seqs).toEqual(seqs.map((_, index) => (seqs[0] ?? 0) + index));
      expect(screen.resyncs).toBe(0);
      await matchesHost(context, screen.view);
    },
  },
  {
    name: "tác vụ: job.wait thành công",
    needs: ["session.create", "session.get", "turn.start", "session.compact", "job.get"],
    async run(context) {
      const session_id = await compactable(context);
      const { job_id } = await context.api.session.compact({ session_id });
      expect(await context.api.job.wait(job_id)).toBeDefined();
      expect((await context.api.job.get({ job_id })).state).toBe("succeeded");
    },
  },
  {
    name: "tác vụ: hủy",
    needs: [
      "session.create",
      "session.get",
      "turn.start",
      "session.compact",
      "job.get",
      "job.cancel",
    ],
    async run(context) {
      const session_id = await compactable(context);
      const { job_id } = await context.api.session.compact({ session_id });
      const waiting = context.api.job.wait(job_id).catch((error: unknown) => error);
      await context.api.job.cancel({ job_id });
      expect(isApiError(await waiting, "cancelled")).toBe(true);
    },
  },
  ...vmScenarios,
  ...assistantScenarios,
  ...companyScenarios,
];

/** A session with some history, so that there is something to compact. */
async function compactable(context: Context): Promise<string> {
  const session = await newSession(context);
  const screen = await follow(context, session);
  const { turn } = await say(context.api, session, PROMPTS.chat);
  await screen.ended(turn.turn_id);
  await until(() => !screen.view.session.active_turn_id, "phiên rảnh");
  return session;
}

/**
 * Await it at the top of a test file: the host is asked first what it serves.
 * Scenarios that need something in `unavailable` are skipped.
 */
export async function contractSuite(
  name: string,
  open: OpenHost,
  unavailable: ContractNeed[] = [],
): Promise<void> {
  let served = new Set<string>();
  await using(open, undefined, async ({ api }) => {
    const { methods } = await api.connect({ client: CLIENT });
    served = new Set(methods);
  });
  describe(`hợp đồng v4: ${name}`, () => {
    for (const scenario of SCENARIOS) {
      const missing = scenario.needs.filter((method) => !served.has(method));
      if (missing.length > 0) {
        console.warn(`Bỏ qua "${scenario.name}": host chưa có ${missing.join(", ")}.`);
        test.skip(scenario.name, () => undefined);
      } else if (scenario.host && unavailable.includes(scenario.host)) {
        console.warn(`Bỏ qua "${scenario.name}": chưa dựng được host cho ${scenario.host}.`);
        test.skip(scenario.name, () => undefined);
      } else {
        test(scenario.name, () => using(open, scenario.host, scenario.run), 30_000);
      }
    }
  });
}

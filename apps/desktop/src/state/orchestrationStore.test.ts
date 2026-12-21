import { expect, mock, test } from "bun:test";
import type {
  OrchChange,
  OrchDispatch,
  OrchDispatchState,
  OrchGate,
  OrchMessage,
  OrchRun,
  OrchTask,
  OrchTaskState,
  OrchUpdateNotification,
  OrchWorker,
  OrchWorkerState,
} from "../generated/protocol";
import type { Method, MethodTypes } from "../ipc/client";
import type { HostClient } from "../ipc/host";
import {
  applyOrchChange,
  createOrchestrationStore,
  detailFromSnapshot,
  type OrchRunDetail,
} from "./orchestrationStore";

const run: OrchRun = {
  id: "run-1",
  objective: "Mục tiêu thử",
  coordinator_session_id: "sess-1",
  created_ms: 1_000,
  updated_ms: 1_000,
};

function task(
  id: string,
  state: OrchTaskState,
  deps: string[] = [],
  attempt = 0,
): OrchTask {
  return {
    id,
    run_id: run.id,
    title: `Task ${id}`,
    spec: `Spec ${id}`,
    deps,
    state,
    attempt,
    created_ms: 1_000 + Number(id.replace(/\D/g, "") || 0),
    updated_ms: 1_000,
  };
}

function worker(state: OrchWorkerState, extra: Partial<OrchWorker> = {}): OrchWorker {
  return { agent: "internal", isolation: "shared", state, ...extra };
}

function dispatch(
  id: string,
  taskId: string,
  state: OrchDispatchState,
  workerState: OrchWorkerState,
  extra: Partial<OrchDispatch> = {},
): OrchDispatch {
  return {
    id,
    run_id: run.id,
    task_id: taskId,
    state,
    worker: worker(workerState),
    depth: 1,
    files_modified: [],
    created_ms: 2_000,
    updated_ms: 2_000,
    ...extra,
  };
}

function gate(id: string, taskId: string, state: OrchGate["state"]): OrchGate {
  return {
    id,
    run_id: run.id,
    task_id: taskId,
    question: "Ship it?",
    options: ["yes", "no"],
    state,
    created_ms: 3_000,
  };
}

function message(id: string, body: string): OrchMessage {
  return {
    id,
    run_id: run.id,
    kind: "question",
    from: "agent:internal",
    to: `run:${run.id}`,
    subject: "Hỏi",
    body,
    created_ms: 4_000,
  };
}

function update(change: OrchChange): OrchUpdateNotification {
  return { run_id: run.id, change };
}

function snapshot(overrides: Partial<OrchRunDetail> = {}) {
  return {
    run: overrides.run ?? run,
    tasks: Object.values(overrides.tasks ?? {}),
    dispatches: Object.values(overrides.dispatches ?? {}),
    gates: Object.values(overrides.gates ?? {}),
  };
}

function mockedHost(handle: (method: Method, params: MethodTypes[Method]["params"]) => unknown) {
  const call = mock(async (method: Method, params: MethodTypes[Method]["params"]) => handle(method, params));
  const host: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  return { call, host };
}

test("U14: store applies a fake orch/update chain (add tasks, state changes, worker done)", async () => {
  const { host } = mockedHost((method) => {
    if (method === "orch/run.get") return snapshot();
    if (method === "orch/message.list") return { messages: [] };
    return { runs: [run] };
  });
  const store = createOrchestrationStore();
  await store.getState().openRun(host, run.id);
  expect(store.getState().detail?.run.id).toBe(run.id);

  const changes: OrchChange[] = [
    { type: "task_upserted", task: task("task-1", "ready") },
    { type: "task_upserted", task: task("task-2", "pending", ["task-1"]) },
    { type: "task_upserted", task: task("task-3", "pending", ["task-1"]) },
    { type: "task_upserted", task: { ...task("task-1", "dispatched", [], 1) } },
    { type: "dispatch_upserted", dispatch: dispatch("disp-1", "task-1", "pending", "starting") },
    { type: "dispatch_upserted", dispatch: dispatch("disp-1", "task-1", "dispatched", "ready") },
    { type: "dispatch_upserted", dispatch: dispatch("disp-1", "task-1", "completed", "succeeded", { outcome: "succeeded" }) },
    { type: "task_upserted", task: task("task-1", "completed", [], 1) },
    { type: "task_upserted", task: task("task-2", "ready", ["task-1"]) },
    { type: "task_upserted", task: task("task-3", "ready", ["task-1"]) },
    { type: "message_added", message: message("msg-1", "worker xong") },
    { type: "gate_upserted", gate: gate("gate-1", "task-2", "resolved") },
  ];
  for (const change of changes) {
    store.getState().applyUpdate(host, update(change));
  }
  const detail = store.getState().detail!;
  expect(Object.keys(detail.tasks).sort()).toEqual(["task-1", "task-2", "task-3"]);
  expect(detail.tasks["task-1"]?.state).toBe("completed");
  expect(detail.tasks["task-2"]?.state).toBe("ready");
  expect(detail.tasks["task-3"]?.state).toBe("ready");
  expect(detail.dispatches["disp-1"]?.state).toBe("completed");
  expect(detail.dispatches["disp-1"]?.worker.state).toBe("succeeded");
  expect(detail.messages.map((item) => item.id)).toEqual(["msg-1"]);
  expect(detail.gates["gate-1"]?.state).toBe("resolved");
  expect(store.getState().detailFailed).toBe(false);
});

test("reducer upserts are idempotent and keep message order", () => {
  const base = detailFromSnapshot(snapshot(), [message("msg-1", "first"), message("msg-2", "second")]);
  const changes: OrchChange[] = [
    { type: "task_upserted", task: task("task-1", "ready") },
    { type: "message_added", message: { ...message("msg-1", "first"), delivered_ms: 5_000 } },
    { type: "message_added", message: message("msg-3", "third") },
  ];
  let detail = base;
  for (const change of changes) detail = applyOrchChange(detail, change).detail;
  const once = detail;
  for (const change of changes) detail = applyOrchChange(detail, change).detail;
  expect(detail).toEqual(once);
  expect(detail.messages.map((item) => item.id)).toEqual(["msg-1", "msg-2", "msg-3"]);
  expect(detail.messages[0]?.delivered_ms).toBe(5_000);
  expect(Object.keys(detail.tasks)).toEqual(["task-1"]);
  // Changes belonging to another Run are ignored, not treated as orphans.
  const other = applyOrchChange(detail, {
    type: "task_upserted",
    task: { ...task("task-x", "ready"), run_id: "run-other" },
  });
  expect(other.changed).toBe(false);
  expect(other.orphan).toBe(false);
  expect(other.detail).toBe(detail);
});

test("updates arriving while the snapshot loads are buffered and replayed after it", async () => {
  let resolveRunGet!: (value: unknown) => void;
  let resolveMessages!: (value: unknown) => void;
  const { host } = mockedHost((method) => {
    if (method === "orch/run.get") {
      return new Promise((done) => {
        resolveRunGet = done;
      });
    }
    if (method === "orch/message.list") {
      return new Promise((done) => {
        resolveMessages = done;
      });
    }
    return { runs: [run] };
  });
  const store = createOrchestrationStore();
  const opening = store.getState().openRun(host, run.id);
  // Updates arrive before the snapshot resolves.
  store.getState().applyUpdate(host, update({ type: "task_upserted", task: task("task-1", "ready") }));
  store.getState().applyUpdate(host, update({ type: "task_upserted", task: task("task-1", "dispatched", [], 1) }));
  store.getState().applyUpdate(host, update({ type: "dispatch_upserted", dispatch: dispatch("disp-1", "task-1", "pending", "starting") }));
  expect(store.getState().pending).toHaveLength(3);
  expect(store.getState().detail).toBeUndefined();
  resolveRunGet(snapshot());
  resolveMessages({ messages: [] });
  await opening;
  const detail = store.getState().detail!;
  expect(store.getState().pending).toEqual([]);
  expect(detail.tasks["task-1"]?.state).toBe("dispatched");
  expect(detail.dispatches["disp-1"]?.state).toBe("pending");
});

test("an orphan change triggers a resync that rebuilds the detail", async () => {
  let runGets = 0;
  const { host } = mockedHost((method) => {
    if (method === "orch/run.get") {
      runGets += 1;
      if (runGets === 1) return snapshot();
      return snapshot({
        tasks: { "task-1": task("task-1", "ready") },
        dispatches: { "disp-1": dispatch("disp-1", "task-1", "pending", "starting") },
      });
    }
    if (method === "orch/message.list") return { messages: [] };
    return { runs: [run] };
  });
  const store = createOrchestrationStore();
  await store.getState().openRun(host, run.id);
  expect(runGets).toBe(1);
  // The dispatch references a task the open detail does not have yet.
  store.getState().applyUpdate(host, update({
    type: "dispatch_upserted",
    dispatch: dispatch("disp-1", "task-1", "pending", "starting"),
  }));
  await new Promise((resolve) => setTimeout(resolve, 10));
  expect(runGets).toBe(2);
  const detail = store.getState().detail!;
  expect(detail.tasks["task-1"]?.state).toBe("ready");
  expect(detail.dispatches["disp-1"]?.state).toBe("pending");
});

test("updates for another Run only touch the runs list; run_upserted refreshes the open Run", async () => {
  const runTwo: OrchRun = { ...run, id: "run-2", objective: "Run khác" };
  const { host, call } = mockedHost((method) => {
    if (method === "orch/run.get") return snapshot();
    if (method === "orch/message.list") return { messages: [] };
    return { runs: [run] };
  });
  const store = createOrchestrationStore();
  await store.getState().refreshRuns(host);
  await store.getState().openRun(host, run.id);
  const before = store.getState().detail;
  store.getState().applyUpdate(host, { run_id: "run-2", change: { type: "run_upserted", run: runTwo } });
  expect(store.getState().detail).toBe(before);
  expect(store.getState().runs?.map((item) => item.id)).toEqual(["run-1", "run-2"]);
  expect(store.getState().detail?.run.id).toBe("run-1");
  store.getState().applyUpdate(host, update({
    type: "run_upserted",
    run: { ...run, objective: "Đổi tên", updated_ms: 9_000 },
  }));
  expect(store.getState().detail?.run.objective).toBe("Đổi tên");
  expect(store.getState().runs?.find((item) => item.id === "run-1")?.objective).toBe("Đổi tên");
  // Non-run changes bump the run's updated_ms in the list.
  store.getState().applyUpdate(host, update({
    type: "task_upserted",
    task: { ...task("task-1", "ready"), updated_ms: 12_000 },
  }));
  expect(store.getState().runs?.find((item) => item.id === "run-1")?.updated_ms).toBe(12_000);
  // Only the initial reads were made: no unexpected RPC calls.
  expect(call.mock.calls.filter(([method]) => method === "orch/run.get")).toHaveLength(1);
});

test("reset clears the runs list, open detail and pending buffer", async () => {
  const { host } = mockedHost((method) => {
    if (method === "orch/run.get") return snapshot();
    if (method === "orch/message.list") return { messages: [] };
    return { runs: [run] };
  });
  const store = createOrchestrationStore();
  await store.getState().refreshRuns(host);
  await store.getState().openRun(host, run.id);
  store.getState().applyUpdate(host, update({ type: "task_upserted", task: task("task-1", "ready") }));
  store.getState().reset();
  expect(store.getState().runs).toBeUndefined();
  expect(store.getState().detail).toBeUndefined();
  expect(store.getState().detailRunId).toBeUndefined();
  expect(store.getState().pending).toEqual([]);
  expect(store.getState().detailLoading).toBe(false);
});

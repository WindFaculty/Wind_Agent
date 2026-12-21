import { expect, mock, test } from "bun:test";
import type {
  ApprovalEntry,
  OrchDispatch,
  OrchGate,
  OrchMessage,
  OrchRun,
  OrchTask,
} from "../generated/protocol";
import type { Method, MethodTypes } from "../ipc/client";
import type { HostClient } from "../ipc/host";
import { createAttentionStore } from "./attentionStore";

const run: OrchRun = {
  id: "run-1",
  objective: "Mục tiêu",
  coordinator_session_id: "sess-1",
  created_ms: 1_000,
  updated_ms: 5_000,
};

const task: OrchTask = {
  id: "task-1",
  run_id: run.id,
  title: "Task 1",
  spec: "spec",
  deps: [],
  state: "blocked",
  attempt: 0,
  created_ms: 1_000,
  updated_ms: 1_000,
};

const dispatch: OrchDispatch = {
  id: "disp-1",
  run_id: run.id,
  task_id: task.id,
  state: "dispatched",
  worker: { agent: "codex", isolation: "shared", state: "ready" },
  depth: 1,
  files_modified: [],
  created_ms: 2_000,
  updated_ms: 2_000,
};

function gate(overrides: Partial<OrchGate> = {}): OrchGate {
  return {
    id: "gate-1",
    run_id: run.id,
    task_id: task.id,
    question: "Chọn?",
    options: ["a", "b"],
    state: "pending",
    created_ms: 3_000,
    ...overrides,
  };
}

function question(overrides: Partial<OrchMessage> = {}): OrchMessage {
  return {
    id: "msg-q1",
    run_id: run.id,
    dispatch_id: dispatch.id,
    kind: "question",
    from: "agent:codex",
    to: `run:${run.id}`,
    subject: "Hỏi",
    body: "Làm gì?",
    created_ms: 4_000,
    ...overrides,
  };
}

function approval(overrides: Partial<ApprovalEntry> = {}): ApprovalEntry {
  return {
    run_id: run.id,
    category: "delete",
    reason: "Xóa tệp",
    details: "tmp/a.log",
    action_key: "disp-1:abc",
    since_at_ms: 4_500,
    dispatch_id: dispatch.id,
    ...overrides,
  };
}

function approvalMail(overrides: Partial<OrchMessage> = {}): OrchMessage {
  return question({
    id: "msg-appr",
    kind: "approval",
    from: "system",
    subject: "approval needed: delete — Xóa tệp",
    body: "task: task-1\ndispatch: disp-1\ncategory: delete\naction: Xóa tệp tmp/a.log\nreason: Xóa tệp\ndetails:\ntmp/a.log\nscope: coordinator\n",
    created_ms: 4_500,
    ...overrides,
  });
}

function mockedHost(
  handle: (method: Method, params: MethodTypes[Method]["params"]) => unknown,
) {
  const call = mock(async (method: Method, params: MethodTypes[Method]["params"]) =>
    handle(method, params),
  );
  const host: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  return { call, host };
}

function baseHandler(options: {
  runs?: OrchRun[];
  tasks?: OrchTask[];
  gates?: OrchGate[];
  messages?: OrchMessage[];
  approvals?: ApprovalEntry[];
} = {}) {
  return (method: Method) => {
    switch (method) {
      case "orch/run.list":
        return { runs: options.runs ?? [run] };
      case "orch/run.get":
        return {
          run,
          tasks: options.tasks ?? [task],
          dispatches: [dispatch],
          gates: options.gates ?? [],
        };
      case "orch/message.list":
        return { messages: options.messages ?? [] };
      case "approvals/list":
        return { approvals: options.approvals ?? [] };
      default:
        throw new Error(`unexpected ${method}`);
    }
  };
}

async function settle() {
  await new Promise((resolve) => setTimeout(resolve, 10));
}

test("refresh loads Run snapshots and orchestration approvals and derives the inbox", async () => {
  const { host } = mockedHost(
    baseHandler({
      gates: [gate()],
      messages: [question(), approvalMail()],
      approvals: [approval(), approval({ action_key: "other", dispatch_id: undefined })],
    }),
  );
  const store = createAttentionStore();
  await store.getState().refresh(host);
  const state = store.getState();
  expect(state.loaded).toBe(true);
  expect(state.failed).toBe(false);
  expect(Object.keys(state.snapshots)).toEqual([run.id]);
  expect(state.approvals).toHaveLength(1);
  expect(state.items.map((item) => item.kind)).toEqual(["gate", "question", "approval"]);
  expect(state.decisions).toEqual([]);
});

test("refresh reads at most the 20 most recently updated Runs", async () => {
  const runs: OrchRun[] = Array.from({ length: 25 }, (_, index) => ({
    ...run,
    id: `run-${index + 1}`,
    updated_ms: 10_000 - index,
  }));
  const requested: string[] = [];
  const { host } = mockedHost((method, params) => {
    if (method === "orch/run.list") return { runs };
    if (method === "orch/run.get") {
      const runId = (params as { run_id: string }).run_id;
      requested.push(runId);
      return { run: runs.find((item) => item.id === runId)!, tasks: [], dispatches: [], gates: [] };
    }
    if (method === "orch/message.list") return { messages: [] };
    if (method === "approvals/list") return { approvals: [] };
    throw new Error(`unexpected ${method}`);
  });
  const store = createAttentionStore();
  await store.getState().refresh(host);
  expect(requested).toHaveLength(20);
  expect(requested).toContain("run-1");
  expect(requested).not.toContain("run-25");
  expect(Object.keys(store.getState().snapshots)).toHaveLength(20);
});

test("orch/update upserts into loaded snapshots and refreshes for unknown Runs", async () => {
  const handler = baseHandler({ messages: [question()] });
  const { host, call } = mockedHost(handler);
  const store = createAttentionStore();
  // Not loaded yet: updates are ignored (opening the inbox refreshes).
  store.getState().applyOrchUpdate(host, {
    run_id: run.id,
    change: { type: "message_added", message: question({ id: "msg-ignored" }) },
  });
  expect(store.getState().items).toEqual([]);

  await store.getState().refresh(host);
  expect(store.getState().items.map((item) => item.kind)).toEqual(["question"]);

  // An answer in the thread hides the question.
  store.getState().applyOrchUpdate(host, {
    run_id: run.id,
    change: {
      type: "message_added",
      message: {
        id: "msg-a1",
        run_id: run.id,
        dispatch_id: dispatch.id,
        kind: "answer",
        from: "human",
        to: `dispatch:${dispatch.id}`,
        subject: "Re: Hỏi",
        body: "Làm X",
        thread_id: "msg-q1",
        created_ms: 5_000,
      },
    },
  });
  expect(store.getState().items).toEqual([]);
  expect(store.getState().snapshots[run.id]?.messages).toHaveLength(2);

  // A new pending gate appears live.
  store.getState().applyOrchUpdate(host, {
    run_id: run.id,
    change: { type: "gate_upserted", gate: gate({ id: "gate-live" }) },
  });
  expect(store.getState().items.map((item) => item.key)).toEqual(["gate:gate-live"]);

  // A change for a Run not in the snapshots triggers a coalesced refresh.
  const runListBefore = call.mock.calls.filter(([method]) => method === "orch/run.list").length;
  store.getState().applyOrchUpdate(host, {
    run_id: "run-unknown",
    change: {
      type: "run_upserted",
      run: { ...run, id: "run-unknown", updated_ms: 9_000 },
    },
  });
  store.getState().applyOrchUpdate(host, {
    run_id: "run-unknown",
    change: {
      type: "message_added",
      message: { ...question({ id: "msg-u1" }), run_id: "run-unknown" },
    },
  });
  await settle();
  const runListAfter = call.mock.calls.filter(([method]) => method === "orch/run.list").length;
  expect(runListAfter).toBeGreaterThan(runListBefore);
  // Coalesced: one in-flight refresh plus at most one queued follow-up.
  expect(runListAfter - runListBefore).toBeLessThanOrEqual(2);
});

test("approvals/changed refreshes only approvals and decideApproval replies with a structured decision", async () => {
  const approvals: ApprovalEntry[] = [approval()];
  const approvalMailMessage = approvalMail();
  const answer: OrchMessage = {
    id: "msg-approval-answer",
    run_id: run.id,
    dispatch_id: dispatch.id,
    kind: "answer",
    from: "human",
    to: `dispatch:${dispatch.id}`,
    subject: "Re: approval needed: delete — Xóa tệp",
    body: "Approval granted (delete): Xóa tệp tmp/a.log. Approved by human.",
    thread_id: approvalMailMessage.id,
    created_ms: 9_000,
  };
  const { host, call } = mockedHost((method, params) => {
    if (method === "approvals/list") return { approvals: [...approvals] };
    if (method === "orch/message.reply") {
      const received = params as MethodTypes["orch/message.reply"]["params"];
      expect(received.message_id).toBe(approvalMailMessage.id);
      expect(received.decision).toBe("allow");
      expect(received.body).toBe("Đã cho phép");
      approvals.splice(0, approvals.length);
      return { message: answer };
    }
    return baseHandler({ approvals: [...approvals], messages: [approvalMailMessage] })(method);
  });
  const store = createAttentionStore();
  await store.getState().refresh(host);
  expect(store.getState().items.map((item) => item.kind)).toEqual(["approval"]);

  const runListBefore = call.mock.calls.filter(([method]) => method === "orch/run.list").length;
  approvals.splice(0, approvals.length);
  store.getState().applyApprovalsChanged(host);
  await settle();
  expect(call.mock.calls.filter(([method]) => method === "orch/run.list").length).toBe(runListBefore);
  expect(store.getState().items).toEqual([]);

  approvals.push(approval());
  await store.getState().refreshApprovals(host);
  expect(store.getState().items).toHaveLength(1);
  const result = await store
    .getState()
    .decideApproval(host, approvalMailMessage, "allow", "Đã cho phép", "req-approval-1");
  expect(result.id).toBe(answer.id);
  expect(call.mock.calls).toContainEqual([
    "orch/message.reply",
    {
      message_id: approvalMailMessage.id,
      body: "Đã cho phép",
      request_id: "req-approval-1",
      decision: "allow",
    },
  ]);
  expect(store.getState().approvals).toEqual([]);
  expect(store.getState().items).toEqual([]);
  await settle();
});

test("resolveGate and replyQuestion call the RPCs and update the snapshot", async () => {
  const resolvedGate = gate({ state: "resolved", resolution: "a", resolved_ms: 9_000 });
  const answer: OrchMessage = {
    id: "msg-a1",
    run_id: run.id,
    dispatch_id: dispatch.id,
    kind: "answer",
    from: "human",
    to: `dispatch:${dispatch.id}`,
    subject: "Re: Hỏi",
    body: "Làm X",
    thread_id: "msg-q1",
    created_ms: 9_100,
  };
  const { host, call } = mockedHost((method) => {
    if (method === "orch/gate.resolve") return { gate: resolvedGate };
    if (method === "orch/message.reply") return { message: answer };
    return baseHandler({ gates: [gate()], messages: [question()] })(method);
  });
  const store = createAttentionStore();
  await store.getState().refresh(host);
  expect(store.getState().items.map((item) => item.kind)).toEqual(["gate", "question"]);

  const gateResult = await store.getState().resolveGate(host, "gate-1", "a", "req-gate");
  expect(gateResult.state).toBe("resolved");
  expect(call.mock.calls).toContainEqual([
    "orch/gate.resolve",
    { gate_id: "gate-1", resolution: "a", request_id: "req-gate" },
  ]);
  expect(store.getState().items.map((item) => item.kind)).toEqual(["question"]);
  expect(store.getState().snapshots[run.id]?.gates["gate-1"]?.state).toBe("resolved");

  const replyResult = await store.getState().replyQuestion(host, "msg-q1", "Làm X", "req-reply");
  expect(replyResult.id).toBe("msg-a1");
  expect(call.mock.calls).toContainEqual([
    "orch/message.reply",
    { message_id: "msg-q1", body: "Làm X", request_id: "req-reply" },
  ]);
  expect(store.getState().items).toEqual([]);
  await settle();
});

test("conflicts are recorded until dismissed and reset clears everything", async () => {
  const { host } = mockedHost(baseHandler({ gates: [gate()] }));
  const store = createAttentionStore();
  await store.getState().refresh(host);
  store.getState().recordConflict("gate:gate-1", "Quyết định: Chọn?", "Đã có câu trả lời khác");
  expect(store.getState().conflicts["gate:gate-1"]?.label).toBe("Quyết định: Chọn?");
  store.getState().dismissConflict("gate:gate-1");
  expect(store.getState().conflicts).toEqual({});
  store.getState().recordConflict("k", "l", "t");
  store.getState().reset();
  expect(store.getState().loaded).toBe(false);
  expect(store.getState().snapshots).toEqual({});
  expect(store.getState().items).toEqual([]);
  expect(store.getState().conflicts).toEqual({});
});

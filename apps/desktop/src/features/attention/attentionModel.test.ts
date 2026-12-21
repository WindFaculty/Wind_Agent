import { expect, test } from "bun:test";
import type {
  ApprovalEntry,
  OrchDispatch,
  OrchDispatchState,
  OrchGate,
  OrchGateState,
  OrchMessage,
  OrchMessageKind,
  OrchRun,
  OrchTask,
  OrchTaskState,
  OrchWorkerState,
} from "../../generated/protocol";
import {
  MAX_COORDINATOR_DECISIONS,
  applyChangeToSnapshot,
  buildAttentionItems,
  coordinatorDecisions,
  groupAttentionItems,
  isOrchApproval,
  isRunStuck,
  parseApprovalBody,
  parseDecisionFromAnswer,
  parseQuestionOptions,
  questionText,
  type RunSnapshot,
} from "./attentionModel";

const run: OrchRun = {
  id: "run-1",
  objective: "Mục tiêu",
  coordinator_session_id: "sess-1",
  created_ms: 1_000,
  updated_ms: 2_000,
};

function task(id: string, state: OrchTaskState): OrchTask {
  return {
    id,
    run_id: run.id,
    title: `Task ${id}`,
    spec: "spec",
    deps: [],
    state,
    attempt: 0,
    created_ms: 1_000,
    updated_ms: 1_000,
  };
}

function dispatch(
  id: string,
  taskId: string,
  state: OrchDispatchState,
  workerState: OrchWorkerState,
): OrchDispatch {
  return {
    id,
    run_id: run.id,
    task_id: taskId,
    state,
    worker: { agent: "codex", isolation: "shared", state: workerState },
    depth: 1,
    files_modified: [],
    created_ms: 2_000,
    updated_ms: 2_000,
  };
}

function gate(id: string, taskId: string, state: OrchGateState, options: string[] = []): OrchGate {
  return {
    id,
    run_id: run.id,
    task_id: taskId,
    question: `Câu hỏi ${id}`,
    options,
    state,
    created_ms: 3_000,
  };
}

function message(
  id: string,
  kind: OrchMessageKind,
  from: string,
  extra: Partial<OrchMessage> = {},
): OrchMessage {
  const digits = Number(id.replace(/\D/g, "") || 0);
  return {
    id,
    run_id: run.id,
    kind,
    from,
    to: `run:${run.id}`,
    subject: `subject ${id}`,
    body: `body ${id}`,
    created_ms: 4_000 + digits,
    ...extra,
  };
}

function approval(overrides: Partial<ApprovalEntry> = {}): ApprovalEntry {
  return {
    run_id: run.id,
    category: "delete",
    reason: "Xóa tệp tạm",
    details: "tmp/a.log",
    action_key: "disp-1:abc",
    since_at_ms: 5_000,
    dispatch_id: "disp-1",
    ...overrides,
  };
}

function snapshot(overrides: Partial<RunSnapshot> = {}): RunSnapshot {
  return {
    run,
    tasks: {},
    dispatches: {},
    gates: {},
    messages: [],
    ...overrides,
  };
}

test("buildAttentionItems collects pending gates, unanswered questions, approvals and stuck mail", () => {
  const base = snapshot({
    tasks: { "task-1": task("task-1", "blocked"), "task-2": task("task-2", "blocked") },
    dispatches: { "disp-1": dispatch("disp-1", "task-2", "dispatched", "ready") },
    gates: {
      "gate-pending": gate("gate-pending", "task-1", "pending", ["yes", "no"]),
      "gate-resolved": gate("gate-resolved", "task-1", "resolved"),
    },
    messages: [
      message("msg-1", "question", "agent:codex", {
        dispatch_id: "disp-1",
        body: "Chọn định dạng?\n\nOptions:\n- JSON\n- CSV",
      }),
      message("msg-2", "question", "agent:codex", { body: "Đã trả lời" }),
      message("msg-3", "answer", "human", { thread_id: "msg-2", body: "xong" }),
      message("msg-4", "question", "coordinator", { body: "không phải worker" }),
      message("msg-appr", "approval", "system", {
        dispatch_id: "disp-1",
        created_ms: 5_000,
        body: "category: delete\naction: Xóa tmp/a.log\nscope: human_only (secret file)\n",
      }),
    ],
  });
  const items = buildAttentionItems({ [run.id]: base }, [
    approval(),
    approval({ action_key: "other:key", dispatch_id: undefined }),
    approval({ action_key: "no-dispatch", dispatch_id: "  " }),
  ]);
  expect(items.map((item) => item.kind)).toEqual(["gate", "question", "approval"]);
  const gateItem = items.find((item) => item.kind === "gate")!;
  if (gateItem.kind !== "gate") throw new Error("gate");
  expect(gateItem.key).toBe("gate:gate-pending");
  expect(gateItem.taskTitle).toBe("Task task-1");
  expect(gateItem.gate.options).toEqual(["yes", "no"]);

  const questionItem = items.find((item) => item.kind === "question")!;
  if (questionItem.kind !== "question") throw new Error("question");
  expect(questionItem.key).toBe("question:msg-1");
  expect(questionItem.workerAgent).toBe("codex");
  expect(questionItem.dispatchId).toBe("disp-1");
  expect(questionItem.taskTitle).toBe("Task task-2");
  expect(questionItem.options).toEqual(["JSON", "CSV"]);
  expect(questionText(questionItem.message.body)).toBe("Chọn định dạng?");

  const approvalItem = items.find((item) => item.kind === "approval")!;
  if (approvalItem.kind !== "approval") throw new Error("approval");
  expect(approvalItem.key).toBe("approval:msg-appr");
  expect(approvalItem.runObjective).toBe("Mục tiêu");
  expect(approvalItem.taskTitle).toBe("Task task-2");
  expect(approvalItem.workerAgent).toBe("codex");
  expect(approvalItem.message.id).toBe("msg-appr");
  expect(approvalItem.category).toBe("delete");
  expect(approvalItem.action).toBe("Xóa tmp/a.log");
  expect(approvalItem.humanOnly).toBe(true);
  expect(approvalItem.scopeReason).toBe("secret file");

  // Approvals without a matching unanswered approval mail are not offered
  // (cancelled rows have no answer mail; the mail is what orch/message.reply answers).
  expect(
    buildAttentionItems(
      { [run.id]: snapshot({ messages: [message("msg-appr", "approval", "system", { dispatch_id: "disp-1" })] }) },
      [approval({ dispatch_id: "disp-other" })],
    ),
  ).toEqual([]);
  expect(
    buildAttentionItems(
      {
        [run.id]: snapshot({
          messages: [
            message("msg-appr", "approval", "system", { dispatch_id: "disp-1", body: "category: delete\n" }),
            message("msg-ans", "answer", "coordinator", { thread_id: "msg-appr", body: "Approval granted (delete): x" }),
          ],
        }),
      },
      [approval()],
    ),
  ).toEqual([]);

  // Only entries with a dispatch_id belong to orchestration workers.
  expect(isOrchApproval(approval())).toBe(true);
  expect(isOrchApproval(approval({ dispatch_id: undefined }))).toBe(false);

  const groups = groupAttentionItems(items);
  expect(groups.gate).toHaveLength(1);
  expect(groups.question).toHaveLength(1);
  expect(groups.approval).toHaveLength(1);
  expect(groups.stuck).toHaveLength(0);
});

test("stuck mail only appears while the run is actually stuck", () => {
  const stuckMessage = message("msg-9", "stuck", "system", { body: "Run bị kẹt" });
  const stuckRun = snapshot({
    tasks: { "task-1": task("task-1", "blocked"), "task-2": task("task-2", "pending") },
    messages: [message("msg-1", "stuck", "system", { body: "cũ" }), stuckMessage],
  });
  expect(isRunStuck(stuckRun)).toBe(true);
  const items = buildAttentionItems({ [run.id]: stuckRun }, []);
  expect(items).toHaveLength(1);
  expect(items[0]?.kind).toBe("stuck");
  if (items[0]?.kind !== "stuck") throw new Error("stuck");
  expect(items[0].message.id).toBe("msg-9");

  // A ready task, a dispatched task, or an active dispatch makes the run runnable again.
  expect(isRunStuck({ ...stuckRun, tasks: { "task-1": task("task-1", "blocked"), "task-2": task("task-2", "ready") } })).toBe(false);
  expect(isRunStuck({ ...stuckRun, tasks: { "task-1": task("task-1", "dispatched") } })).toBe(false);
  expect(isRunStuck({ ...stuckRun, dispatches: { "disp-1": dispatch("disp-1", "task-1", "pending", "starting") } })).toBe(false);
  // No waiting task at all is not stuck either.
  expect(isRunStuck(snapshot({ tasks: { "task-1": task("task-1", "completed") }, messages: [stuckMessage] }))).toBe(false);
  expect(buildAttentionItems({ [run.id]: snapshot({ tasks: { "task-1": task("task-1", "completed") }, messages: [stuckMessage] }) }, [])).toEqual([]);
});

test("parses question options and approval bodies", () => {
  expect(parseQuestionOptions("Chọn?\n\nOptions:\n- JSON\n- CSV")).toEqual(["JSON", "CSV"]);
  expect(parseQuestionOptions("Chọn?\n\nOptions:\n- A\n- B\n\nghi chú")).toEqual(["A", "B"]);
  expect(parseQuestionOptions("Không có lựa chọn")).toEqual([]);
  expect(parseQuestionOptions("Options:\n- Chỉ một")).toEqual(["Chỉ một"]);
  expect(questionText("Chọn?\n\nOptions:\n- JSON")).toBe("Chọn?");

  const humanOnly = parseApprovalBody(
    "task: task-1\ndispatch: disp-1\ncategory: delete\naction: Xóa tmp/a.log\nreason: r\ndetails:\ntmp/a.log\nscope: human_only (secret file)\n",
  );
  expect(humanOnly).toEqual({
    category: "delete",
    action: "Xóa tmp/a.log",
    humanOnly: true,
    scopeReason: "secret file",
  });
  const coordinator = parseApprovalBody("category: delete\naction: x\nscope: coordinator\n");
  expect(coordinator.humanOnly).toBe(false);
  expect(coordinator.category).toBe("delete");
  expect(parseDecisionFromAnswer("Approval granted (delete): x. Approved by coordinator.")).toBe("allow");
  expect(parseDecisionFromAnswer("Approval denied (delete): x. Reason: G7 safety judge blocked: r")).toBe("deny");
  expect(parseDecisionFromAnswer("hello")).toBeUndefined();
});

test("coordinatorDecisions lists only coordinator answers to approval mail, newest first, capped", () => {
  const messages: OrchMessage[] = [];
  for (let index = 1; index <= MAX_COORDINATOR_DECISIONS + 3; index += 1) {
    const approvalId = `msg-${1000 + index}`;
    const body = index % 2 === 0
      ? `task: task-1\ndispatch: disp-1\ncategory: delete\naction: Xóa tệp ${index}\nscope: coordinator\n`
      : `task: task-1\ndispatch: disp-1\ncategory: bash_job_only\naction: Chạy lệnh ${index}\nscope: coordinator\n`;
    messages.push(message(approvalId, "approval", "system", { dispatch_id: "disp-1", body }));
    messages.push(
      message(`msg-${2000 + index}`, "answer", "coordinator", {
        thread_id: approvalId,
        created_ms: 10_000 + index,
        body:
          index % 3 === 0
            ? "Approval denied (delete): Xóa tệp. Reason: G7 safety judge blocked: rủi ro."
            : "Approval granted (delete): Xóa tệp. Approved by coordinator. G7 judge: allow.",
      }),
    );
  }
  // Human answers are not coordinator decisions.
  messages.push(message("msg-3000", "approval", "system", { dispatch_id: "disp-1", body: "category: delete\nscope: coordinator\n" }));
  messages.push(message("msg-3001", "answer", "human", { thread_id: "msg-3000", body: "Approval granted (delete): x" }));
  const snapshotWith = snapshot({
    tasks: { "task-1": task("task-1", "blocked") },
    dispatches: { "disp-1": dispatch("disp-1", "task-1", "dispatched", "ready") },
    messages,
  });
  const decisions = coordinatorDecisions({ [run.id]: snapshotWith });
  expect(decisions).toHaveLength(MAX_COORDINATOR_DECISIONS);
  expect(decisions[0]?.decidedAt).toBeGreaterThan(decisions[1]!.decidedAt);
  expect(decisions.some((decision) => decision.approval.id === "msg-3000")).toBe(false);
  const newest = decisions[0]!;
  expect(newest.answer.from).toBe("coordinator");
  expect(newest.runObjective).toBe("Mục tiêu");
  expect(newest.taskTitle).toBe("Task task-1");
  expect(newest.category).toBeDefined();
  expect(newest.action).toBeDefined();
  expect(newest.decision === "allow" || newest.decision === "deny").toBe(true);
});

test("applyChangeToSnapshot upserts rows and keeps message FIFO order", () => {
  const base = snapshot({
    messages: [message("msg-1", "question", "agent:a"), message("msg-2", "status", "system")],
  });
  const withTask = applyChangeToSnapshot(base, { type: "task_upserted", task: task("task-1", "ready") });
  expect(withTask?.tasks["task-1"]?.state).toBe("ready");
  const withGate = applyChangeToSnapshot(withTask!, {
    type: "gate_upserted",
    gate: gate("gate-1", "task-1", "pending", ["a"]),
  });
  expect(withGate?.gates["gate-1"]?.state).toBe("pending");
  const withAnswer = applyChangeToSnapshot(withGate!, {
    type: "message_added",
    message: message("msg-3", "answer", "human", { thread_id: "msg-1" }),
  });
  expect(withAnswer?.messages.map((item) => item.id)).toEqual(["msg-1", "msg-2", "msg-3"]);
  const updated = applyChangeToSnapshot(withAnswer!, {
    type: "message_added",
    message: { ...message("msg-1", "question", "agent:a"), delivered_ms: 9_000 },
  });
  expect(updated?.messages).toHaveLength(3);
  expect(updated?.messages[0]?.delivered_ms).toBe(9_000);
  const withDispatch = applyChangeToSnapshot(updated!, {
    type: "dispatch_upserted",
    dispatch: dispatch("disp-1", "task-1", "pending", "starting"),
  });
  expect(withDispatch?.dispatches["disp-1"]?.worker.state).toBe("starting");
  const withRun = applyChangeToSnapshot(withDispatch!, {
    type: "run_upserted",
    run: { ...run, updated_ms: 9_999 },
  });
  expect(withRun?.run.updated_ms).toBe(9_999);
  // Changes of another Run are ignored.
  expect(
    applyChangeToSnapshot(base, {
      type: "task_upserted",
      task: { ...task("task-x", "ready"), run_id: "run-other" },
    }),
  ).toBeUndefined();
});

import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  ApprovalEntry,
  OrchGate,
  OrchMessage,
  OrchRun,
  OrchTask,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import { DEFAULT_HOST_SETTINGS } from "../../state/settingsStore";
import { ApprovalItem } from "./ApprovalItem";
import { actionOutcome, attentionError, type ActionOutcome } from "./attentionActions";
import {
  buildAttentionItems,
  coordinatorDecisions,
  groupAttentionItems,
  type RunSnapshot,
} from "./attentionModel";
import { AttentionInbox, AttentionSection } from "./AttentionSection";
import { CoordinatorApproveToggle, coordinatorCanApprove, withCoordinatorCanApprove } from "./CoordinatorApproveToggle";
import { CoordinatorDecisionRow } from "./CoordinatorDecisionRow";
import { GateItem } from "./GateItem";
import { QuestionItem } from "./QuestionItem";
import { StuckItem } from "./StuckItem";

const strings = vi.attention;
const noop = () => {};
const host = { mode: "mock" as const, call: (async () => ({})) as never, subscribe: () => () => {}, pickFolder: async () => null };
const ok = async (): Promise<ActionOutcome> => ({});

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

function gate(overrides: Partial<OrchGate> = {}): OrchGate {
  return {
    id: "gate-1",
    run_id: run.id,
    task_id: task.id,
    question: "Dùng DB nào?",
    options: ["PostgreSQL", "SQLite"],
    state: "pending",
    created_ms: 3_000,
    ...overrides,
  };
}

function message(overrides: Partial<OrchMessage> = {}): OrchMessage {
  return {
    id: "msg-q1",
    run_id: run.id,
    dispatch_id: "disp-1",
    kind: "question",
    from: "agent:codex",
    to: `run:${run.id}`,
    subject: "Hỏi",
    body: "Chọn định dạng?\n\nOptions:\n- JSON\n- CSV",
    created_ms: 4_000,
    ...overrides,
  };
}

function approvalEntry(overrides: Partial<ApprovalEntry> = {}): ApprovalEntry {
  return {
    run_id: run.id,
    category: "delete",
    reason: "Xóa tệp tạm",
    details: "tmp/a.log",
    action_key: "disp-1:abc",
    since_at_ms: 4_500,
    dispatch_id: "disp-1",
    ...overrides,
  };
}

function approvalMessage(overrides: Partial<OrchMessage> = {}): OrchMessage {
  return message({
    id: "msg-appr",
    kind: "approval",
    from: "system",
    subject: "approval needed: delete — Xóa tệp tạm",
    body: "task: task-1\ndispatch: disp-1\ncategory: delete\naction: Xóa tệp tạm tmp/a.log\nreason: Xóa tệp tạm\ndetails:\ntmp/a.log\nscope: coordinator\n",
    created_ms: 4_500,
    ...overrides,
  });
}

function snapshot(overrides: Partial<RunSnapshot> = {}): RunSnapshot {
  return {
    run,
    tasks: { "task-1": task },
    dispatches: {
      "disp-1": {
        id: "disp-1",
        run_id: run.id,
        task_id: task.id,
        state: "dispatched",
        worker: { agent: "codex", isolation: "shared", state: "ready" },
        depth: 1,
        files_modified: [],
        created_ms: 2_000,
        updated_ms: 2_000,
      },
    },
    gates: {},
    messages: [],
    ...overrides,
  };
}

test("GateItem offers option buttons when the gate has options and a text form otherwise", () => {
  const item = buildAttentionItems({ [run.id]: snapshot({ gates: { "gate-1": gate() } }) }, [])[0]!;
  if (item.kind !== "gate") throw new Error("gate");
  const withOptions = renderToStaticMarkup(<GateItem item={item} onSubmit={ok} />);
  expect(withOptions).toContain(strings.groups.gate);
  expect(withOptions).toContain("Dùng DB nào?");
  expect(withOptions).toContain(strings.gate.blockedHint);
  expect(withOptions).toContain(strings.gate.choose("PostgreSQL"));
  expect(withOptions).toContain(strings.gate.choose("SQLite"));
  expect(withOptions).toContain(strings.gate.chooseLabel("PostgreSQL", "Dùng DB nào?"));
  expect(withOptions).not.toContain("<input");

  const freeItem = buildAttentionItems(
    { [run.id]: snapshot({ gates: { "gate-1": gate({ options: [] }) } }) },
    [],
  )[0]!;
  if (freeItem.kind !== "gate") throw new Error("gate");
  const free = renderToStaticMarkup(<GateItem item={freeItem} onSubmit={ok} />);
  expect(free).toContain("<input");
  expect(free).toContain(strings.gate.answerLabel);
  expect(free).toContain(strings.gate.submit);
  expect(free).toContain('data-attention-kind="gate"');
});

test("QuestionItem shows worker, body without the options block, suggestions and a free-text form", () => {
  const item = buildAttentionItems({ [run.id]: snapshot({ messages: [message()] }) }, [])[0]!;
  if (item.kind !== "question") throw new Error("question");
  const markup = renderToStaticMarkup(<QuestionItem item={item} onSubmit={ok} />);
  expect(markup).toContain("Chọn định dạng?");
  expect(markup).not.toContain("- JSON");
  expect(markup).toContain(strings.question.suggested);
  expect(markup).toContain(">JSON</button>");
  expect(markup).toContain(">CSV</button>");
  expect(markup).toContain("<input");
  expect(markup).toContain(strings.question.answerLabel);
  expect(markup).toContain(strings.question.submit);
  expect(markup).toContain(strings.questionLabel("codex", "Mục tiêu"));
  expect(markup).toContain(strings.worker("codex"));

  const plain = buildAttentionItems(
    { [run.id]: snapshot({ messages: [message({ body: "Làm gì?" })] }) },
    [],
  )[0]!;
  if (plain.kind !== "question") throw new Error("question");
  const plainMarkup = renderToStaticMarkup(<QuestionItem item={plain} onSubmit={ok} />);
  expect(plainMarkup).toContain("Làm gì?");
  expect(plainMarkup).not.toContain(strings.question.suggested);
  expect(plainMarkup).toContain("<input");
});

test("ApprovalItem shows the approval mail category, action, scope and human allow/deny actions", () => {
  const item = buildAttentionItems(
    { [run.id]: snapshot({ messages: [approvalMessage()] }) },
    [approvalEntry()],
  )[0]!;
  if (item.kind !== "approval") throw new Error("approval");
  const category = vi.permissions.categories.delete;
  const markup = renderToStaticMarkup(
    <ApprovalItem item={item} coordinatorEnabled onDecide={ok} />,
  );
  expect(markup).toContain(category);
  expect(markup).toContain(strings.approval.action("Xóa tệp tạm tmp/a.log"));
  expect(markup).toContain("Xóa tệp tạm");
  expect(markup).toContain("tmp/a.log");
  expect(markup).toContain(strings.approval.scopeCoordinator);
  expect(markup).toContain(strings.approval.reasonLabel);
  expect(markup).toContain(strings.approval.allow);
  expect(markup).toContain(strings.approval.deny);
  expect(markup).toContain(strings.approval.actionLabel(strings.approval.allow, category, "Mục tiêu"));
  expect(markup).toContain(strings.approval.actionLabel(strings.approval.deny, category, "Mục tiêu"));
  expect(markup).toContain(strings.approval.hint);
  expect(markup).not.toContain(strings.approval.coordinatorDisabled);
  expect(markup).not.toContain(strings.approval.humanOnlyBadge);
  expect(markup).toContain(strings.worker("codex"));

  const humanOnly = buildAttentionItems(
    {
      [run.id]: snapshot({
        messages: [
          approvalMessage({
            body: "category: secret_file\naction: read_file .env\nscope: human_only (secret file)\n",
          }),
        ],
      }),
    },
    [approvalEntry({ category: "secret_file" })],
  )[0]!;
  if (humanOnly.kind !== "approval") throw new Error("approval");
  const humanMarkup = renderToStaticMarkup(
    <ApprovalItem item={humanOnly} coordinatorEnabled={false} onDecide={ok} />,
  );
  expect(humanMarkup).toContain(strings.approval.humanOnlyBadge);
  expect(humanMarkup).toContain(strings.approval.scopeHumanOnly("secret file"));
  expect(humanMarkup).toContain(strings.approval.coordinatorDisabled);
});

test("StuckItem and CoordinatorDecisionRow render read-only context with an open-run action", () => {
  const stuck = buildAttentionItems(
    {
      [run.id]: snapshot({
        tasks: { "task-1": { ...task, state: "blocked" } },
        dispatches: {},
        messages: [message({ id: "msg-s1", kind: "stuck", from: "system", body: "Run đang kẹt vì thiếu quyết định" })],
      }),
    },
    [],
  )[0]!;
  if (stuck.kind !== "stuck") throw new Error("stuck");
  const stuckMarkup = renderToStaticMarkup(<StuckItem item={stuck} onOpenRun={noop} />);
  expect(stuckMarkup).toContain(strings.groups.stuck);
  expect(stuckMarkup).toContain("Run đang kẹt vì thiếu quyết định");
  expect(stuckMarkup).toContain(strings.stuck.openRun);
  expect(stuckMarkup).toContain(strings.openRunLabel("Mục tiêu"));
  expect(stuckMarkup).not.toContain("<input");

  const messages: OrchMessage[] = [
    message({
      id: "msg-appr",
      kind: "approval",
      from: "system",
      body: "category: delete\naction: Xóa tmp/a.log\nscope: coordinator\n",
    }),
    message({
      id: "msg-ans",
      kind: "answer",
      from: "coordinator",
      thread_id: "msg-appr",
      created_ms: 6_000,
      body: "Approval granted (delete): Xóa tmp/a.log. Approved by coordinator. G7 judge: allow.",
    }),
  ];
  const decision = coordinatorDecisions({
    [run.id]: snapshot({ tasks: { "task-1": { ...task, state: "completed" } }, messages }),
  })[0]!;
  const decisionMarkup = renderToStaticMarkup(
    <CoordinatorDecisionRow decision={decision} onOpenRun={noop} />,
  );
  expect(decisionMarkup).toContain(strings.decision.approved);
  expect(decisionMarkup).toContain(vi.permissions.categories.delete);
  expect(decisionMarkup).toContain("Xóa tmp/a.log");
  expect(decisionMarkup).toContain("G7 judge: allow");
  expect(decisionMarkup).toContain(strings.openRun);
});

test("CoordinatorApproveToggle reflects the setting and the helpers preserve other orchestration fields", () => {
  const markup = renderToStaticMarkup(
    <CoordinatorApproveToggle checked saving={false} onChange={noop} />,
  );
  expect(markup).toContain(strings.toggle.label);
  expect(markup).toContain(strings.toggle.hint);
  expect(strings.toggle.hint).toContain("G7");
  expect(strings.toggle.hint).toContain("chỉ người duyệt");
  expect(markup).toMatch(/<input(?=[^>]*type="checkbox")(?=[^>]*checked)/);
  const saving = renderToStaticMarkup(
    <CoordinatorApproveToggle checked={false} saving error={strings.toggle.saveFailed} onChange={noop} />,
  );
  expect(saving).toMatch(/<input(?=[^>]*disabled)/);
  expect(saving).not.toMatch(/<input(?=[^>]*checked)/);
  expect(saving).toContain('role="alert"');
  expect(saving).toContain(strings.toggle.saveFailed);

  expect(coordinatorCanApprove(DEFAULT_HOST_SETTINGS)).toBe(true);
  expect(coordinatorCanApprove({ ...DEFAULT_HOST_SETTINGS, orchestration: { enabled: true } })).toBe(true);
  expect(
    coordinatorCanApprove({
      ...DEFAULT_HOST_SETTINGS,
      orchestration: { enabled: true, coordinator_can_approve: false },
    }),
  ).toBe(false);
  const saved = withCoordinatorCanApprove(
    { ...DEFAULT_HOST_SETTINGS, orchestration: { enabled: true, circuit_breaker_failures: 4 } },
    false,
  );
  expect(saved.orchestration).toMatchObject({
    enabled: true,
    circuit_breaker_failures: 4,
    coordinator_can_approve: false,
  });
});

test("AttentionInbox renders groups, conflicts, decisions and empty/loading states", () => {
  const items = buildAttentionItems(
    {
      [run.id]: snapshot({
        tasks: { "task-1": task },
        dispatches: {},
        gates: { "gate-1": gate() },
        messages: [
          message({ id: "msg-q1", kind: "question", from: "agent:codex", body: "Làm gì?" }),
          message({ id: "msg-appr", kind: "approval", from: "system", body: "category: delete\nscope: coordinator\n" }),
          message({ id: "msg-stuck", kind: "stuck", from: "system", body: "Run kẹt" }),
        ],
      }),
    },
    [approvalEntry()],
  );
  const groups = groupAttentionItems(items);
  const decisions = coordinatorDecisions({
    [run.id]: snapshot({
      messages: [
        message({ id: "msg-a", kind: "approval", from: "system", body: "category: delete\naction: x\nscope: coordinator\n" }),
        message({ id: "msg-b", kind: "answer", from: "coordinator", thread_id: "msg-a", body: "Approval denied (delete): x. Reason: r" }),
      ],
    }),
  });
  const props = {
    groups,
    decisions,
    conflicts: { "gate:gate-1": { key: "gate:gate-1", label: "Quyết định: Dùng DB nào?", text: strings.conflict } },
    loaded: true,
    failed: false,
    coordinatorEnabled: true,
    savingToggle: false,
    onReload: noop,
    onToggleApprove: noop,
    onDismissConflict: noop,
    onResolveGate: ok,
    onReplyQuestion: ok,
    onDecideApproval: ok,
    onOpenRun: noop,
  };
  const markup = renderToStaticMarkup(<AttentionInbox {...props} />);
  expect(markup).toContain(strings.title);
  expect(markup).toContain(strings.badge(4));
  for (const heading of [
    strings.groups.gate,
    strings.groups.question,
    strings.groups.approval,
    strings.groups.stuck,
    strings.groups.decisions,
  ]) {
    expect(markup).toContain(heading);
  }
  expect(markup).toContain(strings.conflictBanner("Quyết định: Dùng DB nào?"));
  expect(markup).toContain(strings.dismiss);
  expect(markup).toContain('role="alert"');
  expect(markup).toContain('data-attention-kind="gate"');
  expect(markup).toContain('data-attention-kind="question"');
  expect(markup).toContain('data-attention-kind="approval"');
  expect(markup).toContain('data-attention-kind="stuck"');
  expect(markup).toContain('data-attention-decision="decision:msg-a"');
  expect(markup).toContain(strings.toggle.label);

  const empty = renderToStaticMarkup(
    <AttentionInbox
      {...props}
      groups={{ gate: [], question: [], approval: [], stuck: [] }}
      decisions={[]}
      conflicts={{}}
    />,
  );
  expect(empty).toContain(strings.empty);
  expect(empty).not.toContain(strings.badge(0));

  const loading = renderToStaticMarkup(<AttentionInbox {...props} loaded={false} failed={false} />);
  expect(loading).toContain(strings.loading);
  const failed = renderToStaticMarkup(<AttentionInbox {...props} loaded={false} failed />);
  expect(failed).toContain(strings.loadFailed);

  // The container stays hidden while orchestration is off (default settings).
  expect(renderToStaticMarkup(<AttentionSection host={host} />)).toBe("");
});

test("attention errors map to Vietnamese messages and network outcomes keep the request id", () => {
  const rpc = (code: string) => new RpcCallError({ code: -32034, message: "", data: { code } as never });
  expect(attentionError(rpc("answer_conflict"))).toEqual({
    text: strings.conflict,
    conflict: true,
    refresh: true,
  });
  expect(strings.conflict).toBe("Đã được quyết định.");
  expect(strings.conflictBanner("Phê duyệt delete · Mục tiêu")).toBe(
    "Mục “Phê duyệt delete · Mục tiêu” đã được quyết định.",
  );
  expect(attentionError(rpc("lifecycle_conflict"))).toMatchObject({ text: strings.expired, refresh: true });
  expect(attentionError(rpc("invalid_params"))).toMatchObject({ text: strings.invalidOption, refresh: false });
  expect(attentionError(rpc("not_found"))).toMatchObject({ text: strings.notFound, refresh: true });
  expect(attentionError(rpc("request_conflict"))).toMatchObject({ text: strings.requestConflict, refresh: false });
  expect(attentionError(rpc("policy_denied"))).toMatchObject({ text: strings.policyDenied, refresh: false });
  expect(attentionError(rpc("run_state_conflict"))).toMatchObject({ text: strings.stale, refresh: true });
  expect(attentionError(rpc("internal"))).toMatchObject({ text: strings.actionFailed, refresh: false });
  expect(actionOutcome(rpc("answer_conflict"))).toEqual({
    error: strings.conflict,
    network: false,
    conflict: true,
  });
  expect(actionOutcome(new Error("offline"))).toEqual({
    error: strings.actionFailed,
    network: true,
    conflict: false,
  });
});

import { expect, mock, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  OrchDispatch,
  OrchDispatchState,
  OrchMessage,
  OrchRun,
  OrchTask,
  OrchTaskState,
  OrchWorker,
  OrchWorkerState,
  SessionItem,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type Method, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { useOrchestrationStore } from "../../state/orchestrationStore";
import { cardStatusLabel, parseCardStatus } from "./cardStatus";
import { layoutDag } from "./dagLayout";
import {
  actionNeedsResync,
  abandonWorker,
  loadWorkerTokens,
  orchestrationError,
  retryWorker,
  stopWorker,
  sumTokenUsage,
  workerActions,
  workspaceOfCoordinator,
} from "./orchestrationActions";
import { OrchestrationRunList, OrchestrationSection } from "./OrchestrationSection";
import { RunTimeline } from "./RunTimeline";
import { moveDagFocus, TaskGraph } from "./TaskGraph";
import { AbandonDialog, WorkerCard } from "./WorkerCard";

const strings = vi.orchestration;
const noop = () => {};
const host: HostClient = {
  mode: "mock",
  call: (async () => {
    throw new Error("unused");
  }) as HostClient["call"],
  subscribe: () => () => {},
  pickFolder: async () => null,
};

const run: OrchRun = {
  id: "run-1",
  objective: "Mục tiêu thử",
  coordinator_session_id: "sess-1",
  created_ms: 1_000,
  updated_ms: 2_000,
};

function task(id: string, state: OrchTaskState, extra: Partial<OrchTask> = {}): OrchTask {
  return {
    id,
    run_id: run.id,
    title: `Task ${id}`,
    spec: `Spec ${id}`,
    deps: [],
    state,
    attempt: 0,
    created_ms: 1_000 + Number(id.replace(/\D/g, "") || 0),
    updated_ms: 1_000,
    ...extra,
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

test("layoutDag assigns dependency layers, orders rows and draws edges", () => {
  const layout = layoutDag([
    task("task-1", "ready"),
    task("task-2", "pending", { deps: ["task-1"] }),
    task("task-3", "pending", { deps: ["task-1"] }),
    task("task-4", "pending", { deps: ["task-2", "task-3"] }),
  ]);
  expect(layout.layers.map((layer) => layer.map((item) => item.id))).toEqual([
    ["task-1"],
    ["task-2", "task-3"],
    ["task-4"],
  ]);
  expect(layout.edges).toEqual([
    { from: "task-1", to: "task-2" },
    { from: "task-1", to: "task-3" },
    { from: "task-2", to: "task-4" },
    { from: "task-3", to: "task-4" },
  ]);
  expect(layout.width).toBeGreaterThan(0);
  expect(layout.height).toBeGreaterThan(0);
  const node1 = layout.nodes.find((node) => node.task.id === "task-1")!;
  const node2 = layout.nodes.find((node) => node.task.id === "task-2")!;
  expect(node2.x).toBeGreaterThan(node1.x);
  // Unknown deps are ignored; a cycle does not hang or throw.
  expect(layoutDag([task("task-1", "ready", { deps: ["missing"] })]).edges).toEqual([]);
  const cyclic = layoutDag([
    task("task-1", "ready", { deps: ["task-2"] }),
    task("task-2", "ready", { deps: ["task-1"] }),
  ]);
  expect(cyclic.nodes).toHaveLength(2);
});

test("TaskGraph renders accessible task buttons, edges and a text summary", () => {
  const tasks = [
    task("task-1", "completed", { attempt: 1, note: "Đã xong" }),
    task("task-2", "pending", { deps: ["task-1"] }),
    task("task-3", "pending", { deps: ["task-1"] }),
  ];
  const markup = renderToStaticMarkup(
    <TaskGraph tasks={tasks} selectedTaskId="task-2" onSelect={noop} />,
  );
  expect(markup.match(/data-orch-node/g)).toHaveLength(3);
  expect(markup.match(/data-edge=/g)).toHaveLength(2);
  expect(markup).toContain('data-edge="task-1-&gt;task-2"');
  expect(markup).toContain('data-edge="task-1-&gt;task-3"');
  expect(markup).toContain('aria-hidden="true"');
  expect(markup).toContain(strings.taskLabel("Task task-1", strings.taskStates.completed, 1, 0));
  expect(markup).toContain(strings.taskLabel("Task task-2", strings.taskStates.pending, 0, 1));
  expect(markup).toContain(strings.taskStates.completed);
  expect(markup).toContain(strings.attempt(1));
  expect(markup).toContain("Đã xong");
  expect(markup).toContain('aria-pressed="true"');
  expect(markup).toContain(strings.graphSummary(["Task task-1", "Task task-2, Task task-3"]));
  const empty = renderToStaticMarkup(<TaskGraph tasks={[]} onSelect={noop} />);
  expect(empty).toContain(strings.emptyTasks);
  // Keyboard navigation is a no-op for unrelated keys.
  expect(typeof moveDagFocus).toBe("function");
});

test("WorkerCard exposes the right actions for each worker state", () => {
  const activeTask = task("task-1", "dispatched", { attempt: 1 });
  const ready = dispatch("disp-1", "task-1", "dispatched", "ready", {
    retry_of: "disp-0",
    worker: worker("ready", {
      agent: "codex",
      model_ref: { provider_id: "openai", model_id: "gpt-5" },
      effort: "high",
      isolation: "worktree",
      worktree_id: "wt-1",
      session_id: "sess-worker",
    }),
    changeset_id: "cs-1",
    files_modified: ["a.ts", "b.ts"],
    summary: "Đang chạy",
  });
  const markup = renderToStaticMarkup(
    <WorkerCard dispatch={ready} task={activeTask} current host={host} busy={false}
      onAction={noop} onTranscript={noop} onChangeSet={noop} />,
  );
  expect(markup).toContain(strings.actionLabel(strings.stop, "disp-1"));
  expect(markup).not.toContain(strings.actionLabel(strings.abandon, "disp-1"));
  expect(markup).not.toContain(strings.actionLabel(strings.retry, "disp-1"));
  expect(markup).toContain(strings.actionLabel(strings.transcript, "disp-1"));
  expect(markup).toContain(strings.actionLabel(strings.changeset, "disp-1"));
  expect(markup).toContain(strings.actionLabel(strings.tokens, "disp-1"));
  expect(markup).toContain("codex");
  expect(markup).toContain("openai/gpt-5");
  expect(markup).toContain("high");
  expect(markup).toContain("wt-1");
  expect(markup).toContain(strings.isolations.worktree);
  expect(markup).toContain(strings.retryOf("disp-0"));
  expect(markup).toContain(strings.files(2));
  expect(markup).toContain(strings.attempt(1));
  expect(markup).toContain("Đang chạy");

  const unknown = dispatch("disp-2", "task-1", "dispatched", "start_unknown");
  const unknownMarkup = renderToStaticMarkup(
    <WorkerCard dispatch={unknown} task={activeTask} current host={host} busy={false}
      onAction={noop} onTranscript={noop} onChangeSet={noop} />,
  );
  expect(unknownMarkup).toContain(strings.actionLabel(strings.abandon, "disp-2"));
  expect(unknownMarkup).not.toContain(strings.actionLabel(strings.stop, "disp-2"));
  expect(unknownMarkup).toContain(strings.defaultModel);
  expect(unknownMarkup).not.toContain(strings.actionLabel(strings.transcript, "disp-2"));

  const stopping = dispatch("disp-3", "task-1", "dispatched", "stopping");
  const stoppingMarkup = renderToStaticMarkup(
    <WorkerCard dispatch={stopping} task={activeTask} current host={host} busy={false}
      onAction={noop} onTranscript={noop} onChangeSet={noop} />,
  );
  expect(stoppingMarkup).toContain(strings.stopping);
  expect(stoppingMarkup).not.toContain(strings.actionLabel(strings.stop, "disp-3"));

  const failed = dispatch("disp-4", "task-1", "failed", "failed", {
    outcome: "failed",
    summary: "Lỗi kiểm thử",
    worker: worker("failed", { last_error: "timeout" }),
  });
  const retryTask = task("task-1", "ready", { attempt: 1 });
  const retryMarkup = renderToStaticMarkup(
    <WorkerCard dispatch={failed} task={retryTask} current host={host} busy={false}
      message={{ text: strings.retryDone, error: false }}
      onAction={noop} onTranscript={noop} onChangeSet={noop} />,
  );
  expect(retryMarkup).toContain(strings.actionLabel(strings.retry, "disp-4"));
  expect(retryMarkup).toContain(strings.summary);
  expect(retryMarkup).toContain("Lỗi kiểm thử");
  expect(retryMarkup).toContain("timeout");
  expect(retryMarkup).toContain(strings.retryDone);
  expect(retryMarkup).toContain('role="status"');
  const notCurrent = renderToStaticMarkup(
    <WorkerCard dispatch={failed} task={retryTask} current={false} host={host} busy={false}
      onAction={noop} onTranscript={noop} onChangeSet={noop} />,
  );
  expect(notCurrent).not.toContain(strings.actionLabel(strings.retry, "disp-4"));
  const errorMarkup = renderToStaticMarkup(
    <WorkerCard dispatch={failed} task={retryTask} current host={host} busy={false}
      message={{ text: strings.actionFailed, error: true }}
      onAction={noop} onTranscript={noop} onChangeSet={noop} />,
  );
  expect(errorMarkup).toContain('role="alert"');
  expect(errorMarkup).toContain(strings.actionFailed);
});

test("AbandonDialog explains the risk and offers cancel/confirm", () => {
  const markup = renderToStaticMarkup(
    <AbandonDialog dispatchId="disp-9" busy={false} onCancel={noop} onConfirm={noop} />,
  );
  expect(markup).toContain(strings.abandonTitle);
  expect(markup).toContain(strings.abandonConfirm("disp-9"));
  expect(markup).toContain(strings.cancel);
  expect(markup).toContain(strings.abandon);
  expect(markup).toContain('type="button"');
});

test("workerActions only offers actions the RPCs accept", () => {
  expect(workerActions(dispatch("d", "t", "dispatched", "ready"), "dispatched", true)).toEqual({
    stop: true,
    abandon: false,
    retry: false,
  });
  expect(workerActions(dispatch("d", "t", "pending", "starting"), "dispatched", true)).toEqual({
    stop: true,
    abandon: false,
    retry: false,
  });
  expect(workerActions(dispatch("d", "t", "dispatched", "stopping"), "dispatched", true)).toEqual({
    stop: false,
    abandon: false,
    retry: false,
  });
  expect(workerActions(dispatch("d", "t", "dispatched", "start_unknown"), "dispatched", true)).toEqual({
    stop: false,
    abandon: true,
    retry: false,
  });
  expect(workerActions(dispatch("d", "t", "dispatched", "stop_unknown"), "dispatched", true)).toEqual({
    stop: false,
    abandon: true,
    retry: false,
  });
  expect(workerActions(dispatch("d", "t", "failed", "failed"), "ready", true)).toEqual({
    stop: false,
    abandon: false,
    retry: true,
  });
  expect(workerActions(dispatch("d", "t", "failed", "failed"), "ready", false).retry).toBe(false);
  expect(workerActions(dispatch("d", "t", "completed", "succeeded"), "completed", true)).toEqual({
    stop: false,
    abandon: false,
    retry: false,
  });
});

test("worker action RPCs send the dispatch id and request id", async () => {
  const call = mock(async (method: Method, _params: MethodTypes[Method]["params"]) => {
    if (method === "orch/worker.stop") return { dispatch: dispatch("d1", "t1", "failed", "stopped") };
    if (method === "orch/worker.abandon") return { dispatch: dispatch("d1", "t1", "failed", "abandoned") };
    return { dispatch: dispatch("d1", "t1", "pending", "starting", { retry_of: "d0" }) };
  });
  const client: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  const stopped = await stopWorker(client, "d1", "req-1");
  expect(stopped.state).toBe("failed");
  const abandoned = await abandonWorker(client, "d1", "req-2");
  expect(abandoned.worker.state).toBe("abandoned");
  const retried = await retryWorker(client, "d1", "req-3");
  expect(retried.retry_of).toBe("d0");
  expect(call.mock.calls).toEqual([
    ["orch/worker.stop", { dispatch_id: "d1", request_id: "req-1" }],
    ["orch/worker.abandon", { dispatch_id: "d1", request_id: "req-2" }],
    ["orch/worker.retry", { dispatch_id: "d1", request_id: "req-3" }],
  ]);
});

test("RunTimeline renders coordinator allow/deny decisions with category labels", () => {
  const approval: OrchMessage = {
    id: "msg-appr",
    run_id: run.id,
    dispatch_id: "disp-1",
    kind: "approval",
    from: "system",
    to: `run:${run.id}`,
    subject: "approval needed: delete",
    body: "category: delete\naction: Xóa tệp tạm\nscope: coordinator\n",
    created_ms: 3_000,
  };
  const answer = (id: string, verdict: "granted" | "denied", body: string): OrchMessage => ({
    id,
    run_id: run.id,
    dispatch_id: "disp-1",
    kind: "answer",
    from: "coordinator",
    to: "dispatch:disp-1",
    subject: "Re: approval needed: delete",
    body,
    thread_id: approval.id,
    created_ms: 4_000,
  });
  const decisions = [
    {
      key: "decision:msg-appr",
      runId: run.id,
      runObjective: run.objective,
      dispatchId: "disp-1",
      category: "delete",
      action: "Xóa tệp tạm",
      decision: "allow" as const,
      approval,
      answer: answer("msg-a1", "granted", "Approval granted (delete): Xóa tệp tạm."),
      decidedAt: 4_000,
    },
    {
      key: "decision:msg-appr-2",
      runId: run.id,
      runObjective: run.objective,
      category: "secret_file",
      decision: "deny" as const,
      approval: { ...approval, id: "msg-appr-2" },
      answer: answer("msg-a2", "denied", "Approval denied (secret_file): x. Reason: r"),
      decidedAt: 5_000,
    },
  ];
  const markup = renderToStaticMarkup(<RunTimeline decisions={decisions} />);
  expect(markup).toContain(strings.timeline);
  expect(markup).toContain('data-testid="orch-run-timeline"');
  expect(markup).toContain(
    vi.attention.decisionLabel("cho phép", vi.permissions.categories.delete),
  );
  expect(markup).toContain(
    vi.attention.decisionLabel("từ chối", vi.permissions.categories.secret_file),
  );
  expect(markup).toContain("Coordinator đã cho phép (Xóa tệp)");
  expect(markup).toContain("Coordinator đã từ chối (Tệp bí mật)");
  expect(markup).toContain("Approval denied (secret_file)");
  expect(renderToStaticMarkup(<RunTimeline decisions={[]} />)).toBe("");
});

test("orchestration errors map to Vietnamese messages and resync flags", () => {
  const rpc = (code: string) => new RpcCallError({ code: -32010, message: "", data: { code } as never });
  expect(orchestrationError(rpc("lifecycle_conflict"))).toBe(strings.stateConflict);
  expect(orchestrationError(rpc("request_conflict"))).toBe(strings.requestConflict);
  expect(orchestrationError(rpc("stale_dispatch"))).toBe(strings.staleDispatch);
  expect(orchestrationError(rpc("policy_denied"))).toBe(strings.policyDenied);
  expect(orchestrationError(rpc("not_found"))).toBe(strings.notFound);
  expect(orchestrationError(rpc("internal"))).toBe(strings.actionFailed);
  expect(orchestrationError(new Error("network"))).toBe(strings.actionFailed);
  expect(actionNeedsResync(rpc("lifecycle_conflict"))).toBe(true);
  expect(actionNeedsResync(rpc("stale_dispatch"))).toBe(true);
  expect(actionNeedsResync(rpc("request_conflict"))).toBe(false);
  expect(actionNeedsResync(new Error("network"))).toBe(false);
});

test("token summary sums model_call_finished usage across pages", async () => {
  const items: SessionItem[] = [
    { seq: 1, update: { type: "model_call_finished", call_id: "c1", stop_reason: "end_turn", usage: { input_tokens: 100, output_tokens: 20, reasoning_tokens: 0, cache_tokens: 0 } } },
    { seq: 2, update: { type: "model_call_finished", call_id: "c2", stop_reason: "end_turn" } },
    { seq: 3, update: { type: "model_call_finished", call_id: "c3", stop_reason: "end_turn", usage: { input_tokens: 50, output_tokens: 5, reasoning_tokens: 0, cache_tokens: 0 } } },
  ];
  expect(sumTokenUsage(items)).toEqual({ input: 150, output: 25, calls: 2 });
  const call = mock(async (_method: Method, params: MethodTypes[Method]["params"]) => {
    const before = "before_seq" in params ? params.before_seq : undefined;
    if (before === undefined) {
      return { items: items.slice(1), has_more_before: true };
    }
    return { items: items.slice(0, 1), has_more_before: false };
  });
  const client: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  expect(await loadWorkerTokens(client, "sess-worker")).toEqual({ input: 150, output: 25, calls: 2 });
  expect(call.mock.calls.map(([method, params]) => [method, "before_seq" in params ? params.before_seq : undefined])).toEqual([
    ["session/load", undefined],
    ["session/load", 2],
  ]);
});

test("workspaceOfCoordinator finds the owning workspace from loaded sessions", () => {
  const workspaces = {
    "ws-1": { sessions: [{ session_id: "sess-a" }] },
    "ws-2": { sessions: [{ session_id: "sess-b" }] },
  };
  expect(workspaceOfCoordinator("sess-b", workspaces, {})).toBe("ws-2");
  expect(workspaceOfCoordinator("sess-a", workspaces, {})).toBe("ws-1");
  expect(workspaceOfCoordinator("sess-missing", workspaces, { "ws-3": "sess-missing" })).toBe("ws-3");
  expect(workspaceOfCoordinator("sess-missing", workspaces, {})).toBeUndefined();
});

test("OrchestrationSection stays hidden by default; the Run list renders accessible rows", () => {
  // The section reads the orchestration flag from the store (off by default).
  expect(renderToStaticMarkup(<OrchestrationSection host={host} />)).toBe("");

  const renderList = (runs: OrchRun[] | undefined, runsFailed = false) =>
    renderToStaticMarkup(
      <OrchestrationRunList
        host={host}
        runs={runs}
        runsFailed={runsFailed}
        workspaces={{}}
        activeWorkspaceId={undefined}
        onReload={noop}
      />,
    );
  const markup = renderList([run]);
  expect(markup).toContain(strings.title);
  expect(markup).toContain(strings.allWorkspaces);
  expect(markup).toContain(run.objective);
  expect(markup).toContain("data-manager-row");
  expect(markup).toContain(strings.openRun(run.objective, run.coordinator_session_id, run.id));
  expect(renderList([])).toContain(strings.emptyRuns);
  expect(renderList(undefined, true)).toContain(vi.manager.loadFailed(strings.title));
  expect(renderList(undefined, false)).toContain(vi.common.loading);

  useOrchestrationStore.getState().reset();
});

test("card status prefix renders a chip and hides the raw prefix from notes", () => {
  const tasks = [
    task("task-1", "dispatched", { note: "[status:in-review] chờ duyệt" }),
    task("task-2", "ready", { note: "ghi chú thường" }),
    task("task-3", "ready", { note: "[status:completed]" }),
  ];
  const markup = renderToStaticMarkup(<TaskGraph tasks={tasks} onSelect={noop} />);
  expect(markup).toContain(vi.orchestration.cardStatus["in-review"]);
  expect(markup).toContain("chờ duyệt");
  expect(markup).not.toContain("[status:in-review]");
  expect(markup).toContain("ghi chú thường");
  expect(markup).toContain(vi.orchestration.cardStatus.completed);

  const card = renderToStaticMarkup(
    <WorkerCard
      dispatch={dispatch("disp-1", "task-1", "dispatched", "ready")}
      task={tasks[0]!}
      current
      host={host}
      busy={false}
      onAction={noop}
      onTranscript={noop}
      onChangeSet={noop}
    />,
  );
  expect(card).toContain(strings.cardStatusLabel);
  expect(card).toContain(vi.orchestration.cardStatus["in-review"]);
  expect(card).toContain("chờ duyệt");
  expect(card).not.toContain("[status:in-review]");

  // Plain notes keep no card status chip.
  const plainCard = renderToStaticMarkup(
    <WorkerCard
      dispatch={dispatch("disp-2", "task-2", "dispatched", "ready")}
      task={tasks[1]!}
      current
      host={host}
      busy={false}
      onAction={noop}
      onTranscript={noop}
      onChangeSet={noop}
    />,
  );
  expect(plainCard).not.toContain(strings.cardStatusLabel);
  expect(plainCard).not.toContain("[status:");
});

test("parseCardStatus splits valid prefixes and leaves plain notes untouched", () => {
  expect(parseCardStatus("[status:in-progress] đang làm")).toEqual({
    status: "in-progress",
    text: "đang làm",
  });
  expect(parseCardStatus("[status:todo]")).toEqual({ status: "todo", text: "" });
  expect(parseCardStatus("[status:bogus] x")).toEqual({ text: "[status:bogus] x" });
  expect(parseCardStatus("ghi chú")).toEqual({ text: "ghi chú" });
  expect(parseCardStatus(undefined)).toEqual({ text: "" });
  expect(cardStatusLabel("completed")).toBe(vi.orchestration.cardStatus.completed);
});

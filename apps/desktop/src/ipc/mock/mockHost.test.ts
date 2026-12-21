import { expect, test } from "bun:test";
import { createMockHost } from "./index";
import { FIXTURE_ROOT } from "./fixtures";
import type { UpdateEnvelope } from "../client";

function waitFor(check: () => boolean, timeoutMs = 5_000): Promise<void> {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (check()) {
        clearInterval(timer);
        resolve();
      } else if (Date.now() - started > timeoutMs) {
        clearInterval(timer);
        reject(new Error("timeout"));
      }
    }, 20);
  });
}

test("mock host streams a turn with strictly increasing per-scope seq", async () => {
  const host = createMockHost();
  const sessionSeqs: number[] = [];
  const workspaceSeqs: number[] = [];
  const sessionUpdates: Extract<UpdateEnvelope, { method: "session/update" }>[] = [];
  host.subscribe((envelope) => {
    if (envelope.method === "session/update") {
      sessionSeqs.push(envelope.params.seq);
      sessionUpdates.push(envelope);
    } else if (envelope.method === "workspace/update") {
      workspaceSeqs.push(envelope.params.seq);
    }
  });

  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const session = await host.call("session/new", {
    workspace_id: workspace.workspace_id,
    model_ref: { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" },
  });
  const prompt = await host.call("session/prompt", {
    session_id: session.session_id,
    client_request_id: crypto.randomUUID(),
    content: [{ type: "text", text: "Xin chào" }],
  });
  expect(prompt.turn_id.startsWith("turn-")).toBe(true);

  await waitFor(() => sessionUpdates.some((update) => update.params.update.type === "turn_completed"));

  expect(sessionSeqs.length).toBeGreaterThan(40);
  expect(sessionSeqs).toEqual([...sessionSeqs].sort((left, right) => left - right));
  expect(new Set(sessionSeqs).size).toBe(sessionSeqs.length);
  expect(workspaceSeqs).toEqual([...workspaceSeqs].sort((left, right) => left - right));

  const chunks = sessionUpdates.filter(
    (update) => update.params.update.type === "agent_message_chunk",
  );
  expect(chunks).toHaveLength(40);

  const tools = sessionUpdates.filter(
    (update) =>
      update.params.update.type === "tool_call" || update.params.update.type === "tool_call_update",
  );
  expect(tools).toHaveLength(2);

  const completed = sessionUpdates.find(
    (update) => update.params.update.type === "turn_completed",
  );
  expect(completed?.params.update).toMatchObject({ state: "completed", stop_reason: "end_turn" });
});

test("mock host exposes gateway diagnostics and clears provider quarantine", async () => {
  const host = createMockHost();
  const diagnostics = await host.gatewayDiagnostics?.();
  expect(diagnostics?.policy.max_derived_candidates).toBe(12);
  expect(diagnostics?.providers.some((provider) => provider.provider_id === "openai")).toBe(true);
  expect(
    diagnostics?.recent_events.some((event) => event.kind === "quarantine_open"),
  ).toBe(true);

  expect(await host.gatewayClearQuarantine?.("openai")).toEqual({ cleared: true });
  const after = await host.gatewayDiagnostics?.();
  expect(after?.providers.some((provider) => provider.provider_id === "openai")).toBe(false);
});

test("session/cancel stops the stream and completes the turn as cancelled", async () => {
  const host = createMockHost();
  const updates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => updates.push(envelope));
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const session = await host.call("session/new", {
    workspace_id: workspace.workspace_id,
    model_ref: { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" },
  });
  const prompt = await host.call("session/prompt", {
    session_id: session.session_id,
    client_request_id: crypto.randomUUID(),
    content: [{ type: "text", text: "Hủy thử" }],
  });

  await new Promise((resolve) => setTimeout(resolve, 120));
  await host.call("session/cancel", {
    session_id: session.session_id,
    turn_id: prompt.turn_id,
  });

  await waitFor(() =>
    updates.some(
      (update) => update.method === "session/update" && update.params.update.type === "turn_completed",
    ),
  );
  const count = updates.length;
  await new Promise((resolve) => setTimeout(resolve, 100));
  expect(updates.length).toBe(count);
  const completed = updates.find(
    (update) => update.method === "session/update" && update.params.update.type === "turn_completed",
  );
  expect(completed?.method === "session/update" ? completed.params.update : null).toMatchObject({
    state: "cancelled",
    stop_reason: "cancelled",
  });
});

test("mock host serves the orchestration fixture and emits orch/update on retry", async () => {
  const host = createMockHost();
  const updates: Extract<UpdateEnvelope, { method: "orch/update" }>[] = [];
  host.subscribe((envelope) => {
    if (envelope.method === "orch/update") updates.push(envelope);
  });
  const list = await host.call("orch/run.list", {});
  expect(list.runs.map((run) => run.id)).toEqual(["run-mock-1"]);
  const got = await host.call("orch/run.get", { run_id: "run-mock-1" });
  expect(got.run.objective).toBe("Xây dựng API quản lý công việc");
  expect(got.tasks.map((task) => task.state)).toEqual([
    "completed",
    "dispatched",
    "blocked",
    "ready",
  ]);
  expect(got.dispatches.map((dispatch) => dispatch.id)).toEqual([
    "disp-mock-1",
    "disp-mock-2",
    "disp-mock-3",
  ]);
  expect(got.gates[0]?.state).toBe("pending");
  await expect(host.call("orch/run.get", { run_id: "run_mock" })).rejects.toMatchObject({
    data: { code: "not_found" },
  });
  const ready = await host.call("orch/task.list", { run_id: "run-mock-1", state: "ready" });
  expect(ready.tasks.map((task) => task.id)).toEqual(["task-mock-4"]);

  const retried = await host.call("orch/worker.retry", {
    dispatch_id: "disp-mock-3",
    request_id: "req-retry-1",
  });
  expect(retried.dispatch.retry_of).toBe("disp-mock-3");
  expect(retried.dispatch.state).toBe("pending");
  expect(retried.dispatch.worker.state).toBe("starting");
  expect(updates.map((update) => update.params.change.type)).toEqual([
    "dispatch_upserted",
    "task_upserted",
  ]);
  const after = await host.call("orch/run.get", { run_id: "run-mock-1" });
  const taskFour = after.tasks.find((task) => task.id === "task-mock-4");
  expect(taskFour?.state).toBe("dispatched");
  expect(taskFour?.attempt).toBe(2);
  const messages = await host.call("orch/message.list", { run_id: "run-mock-1" });
  expect(messages.messages).toHaveLength(2);
  await expect(
    host.call("orch/worker.retry", { dispatch_id: "disp-mock-3", request_id: "req-retry-2" }),
  ).rejects.toMatchObject({ data: { code: "lifecycle_conflict" } });

  const stopped = await host.call("orch/worker.stop", {
    dispatch_id: "disp-mock-2",
    request_id: "req-stop-1",
  });
  expect(stopped.dispatch.state).toBe("failed");
  expect(stopped.dispatch.worker.state).toBe("stopped");
  const abandoned = await host.call("orch/worker.abandon", {
    dispatch_id: "disp-mock-1",
    request_id: "req-abandon-1",
  });
  expect(abandoned.dispatch.id).toBe("disp-mock-1");
  expect(abandoned.dispatch.state).toBe("completed");
  const gate = await host.call("orch/gate.resolve", {
    gate_id: "gate-mock-1",
    resolution: "PostgreSQL",
    request_id: "req-gate-1",
  });
  expect(gate.gate.id).toBe("gate-mock-1");
  expect(gate.gate.resolution).toBe("PostgreSQL");
  expect(gate.gate.state).toBe("resolved");
  await expect(
    host.call("orch/gate.resolve", {
      gate_id: "gate-mock-1",
      resolution: "SQLite",
      request_id: "req-gate-2",
    }),
  ).rejects.toMatchObject({ data: { code: "answer_conflict" } });
  const afterGate = await host.call("orch/run.get", { run_id: "run-mock-1" });
  expect(afterGate.tasks.find((task) => task.id === "task-mock-3")?.state).toBe("ready");
  expect(updates.slice(-2).map((update) => update.params.change.type)).toEqual([
    "gate_upserted",
    "task_upserted",
  ]);

  const reply = await host.call("orch/message.reply", {
    message_id: "msg-mock-1",
    body: "Kèm mã lỗi",
    request_id: "req-reply-1",
  });
  expect(reply.message.kind).toBe("answer");
  expect(reply.message.from).toBe("human");
  expect(reply.message.thread_id).toBe("msg-mock-1");
  expect(reply.message.body).toBe("Kèm mã lỗi");
  await expect(
    host.call("orch/message.reply", {
      message_id: "msg-mock-1",
      body: "Lần hai",
      request_id: "req-reply-2",
    }),
  ).rejects.toMatchObject({ data: { code: "answer_conflict" } });
  const messagesAfter = await host.call("orch/message.list", { run_id: "run-mock-1" });
  expect(messagesAfter.messages).toHaveLength(3);
  expect(updates.at(-1)?.params.change.type).toBe("message_added");

  const approvals = await host.call("approvals/list", {});
  const orchEntry = approvals.approvals.find(
    (entry) => entry.action_key === "disp-mock-2:abc123",
  );
  expect(orchEntry?.dispatch_id).toBe("disp-mock-2");
  const decided = await host.call("approvals/decide", {
    run_id: "run-mock-1",
    action_key: "disp-mock-2:abc123",
    decision: "allow",
  });
  expect(decided.state).toBe("running");
  expect(
    (await host.call("approvals/list", {})).approvals.some(
      (entry) => entry.action_key === "disp-mock-2:abc123",
    ),
  ).toBe(false);
});

test("mock orch approval replies require a structured decision and remove the inbox item", async () => {
  const host = createMockHost();
  const before = await host.call("approvals/list", {});
  expect(before.approvals.some((entry) => entry.action_key === "disp-mock-2:abc123")).toBe(true);

  await expect(
    host.call("orch/message.reply", {
      message_id: "msg-mock-approval",
      body: "Cho phép",
      request_id: "req-approval-missing",
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
  await expect(
    host.call("orch/message.reply", {
      message_id: "msg-mock-1",
      body: "Kèm mã lỗi",
      request_id: "req-question-decision",
      decision: "allow",
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });

  const reply = await host.call("orch/message.reply", {
    message_id: "msg-mock-approval",
    body: "Đồng ý xóa",
    request_id: "req-approval-allow",
    decision: "allow",
  });
  expect(reply.message.kind).toBe("answer");
  expect(reply.message.from).toBe("human");
  expect(reply.message.thread_id).toBe("msg-mock-approval");
  expect(reply.message.body).toContain("Approval granted (delete)");
  expect(reply.message.body).toContain("Approved by human");
  const after = await host.call("approvals/list", {});
  expect(after.approvals.some((entry) => entry.action_key === "disp-mock-2:abc123")).toBe(false);

  await expect(
    host.call("orch/message.reply", {
      message_id: "msg-mock-approval",
      body: "Lần hai",
      request_id: "req-approval-deny",
      decision: "deny",
    }),
  ).rejects.toMatchObject({ data: { code: "answer_conflict" } });
});

test("mock host exposes budgets, Ollama state and provider probes", async () => {
  const host = createMockHost();
  const budgets = await host.call("budgets/status", {});
  expect(budgets.budgets.length).toBeGreaterThan(0);
  expect(budgets.budgets.map((budget) => budget.id)).toContain("budget-total-day");
  expect(budgets.budgets.some((budget) => budget.state !== "ok")).toBe(true);

  const settings = await host.call("settings/get", {});
  await host.call("settings/update", {
    settings: {
      ...settings.settings,
      budgets: [
        ...(settings.settings.budgets ?? []),
        {
          id: "daily-extra",
          scope: "total",
          period: "day",
          limit_usd: "5",
        },
      ],
    },
  });
  const withBudget = await host.call("budgets/status", {});
  expect(withBudget.budgets.some((budget) => budget.id === "daily-extra")).toBe(true);

  const ollama = await host.call("ollama/status", {});
  expect(ollama.running).toBe(true);
  expect(ollama.gpu?.name).toBe("NVIDIA GeForce RTX 4070");
  expect(ollama.loaded).toHaveLength(1);

  expect(await host.call("providers/test", { provider_id: "nvidia" })).toEqual({
    ok: true,
    latency_ms: 180,
  });
  expect(await host.call("providers/test", { provider_id: "exa" })).toMatchObject({
    ok: false,
    error_code: "auth",
  });
  expect(await host.call("browser/status", {})).toEqual({
    installed: false,
    profile_exists: false,
    running: false,
    runs: [],
  });
});

test("mock Ollama pull streams progress and adds the model to the catalogue", async () => {
  const host = createMockHost();
  const updates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => updates.push(envelope));
  await host.call("ollama/pull", { model: "llama3.2:1b" });
  const pulls = updates.filter(
    (envelope) =>
      envelope.method === "host/update" && envelope.params.update.type === "ollama_pull",
  );
  expect(pulls.length).toBeGreaterThanOrEqual(4);
  expect(
    pulls.some(
      (envelope) =>
        envelope.method === "host/update" &&
        envelope.params.update.type === "ollama_pull" &&
        envelope.params.update.completed === 100 &&
        envelope.params.update.status === "success",
    ),
  ).toBe(true);
  expect(
    updates.some(
      (envelope) =>
        envelope.method === "host/update" &&
        envelope.params.update.type === "catalog_changed",
    ),
  ).toBe(true);
  const models = await host.call("models/list", {});
  const pulled = models.models.find((model) => model.model_id === "llama3.2:1b");
  expect(pulled?.local).toBe(true);
});

test("mock host serves worktree list, preview and guarded cleanup apply", async () => {
  const host = createMockHost();
  const listed = await host.call("worktree/list", {});
  expect(listed.worktrees.map((item) => item.worktree_id)).toEqual([
    "wt-mock-clean",
    "wt-mock-ahead",
    "wt-mock-dirty",
    "wt-mock-active",
    "wt-mock-gone",
  ]);
  const preview = await host.call("worktree/cleanup_preview", { older_than_days: 7 });
  expect(preview.eligible_ids).toEqual(["wt-mock-clean", "wt-mock-gone"]);
  const byId = (id: string) => preview.entries.find((item) => item.worktree_id === id);
  expect(byId("wt-mock-ahead")?.keep_reason).toBe("unmerged_commits");
  expect(byId("wt-mock-dirty")?.keep_reason).toBe("dirty");
  expect(byId("wt-mock-active")?.keep_reason).toBe("in_use");

  const withDirty = await host.call("worktree/cleanup_preview", {
    older_than_days: 7,
    include_dirty: true,
  });
  expect(withDirty.eligible_ids).toEqual(["wt-mock-clean", "wt-mock-dirty", "wt-mock-gone"]);
  await expect(
    host.call("worktree/cleanup_apply", {
      preview_token: "nope",
      worktree_ids: ["wt-mock-clean"],
    }),
  ).rejects.toMatchObject({ data: { code: "lifecycle_conflict" } });
  await expect(
    host.call("worktree/cleanup_apply", {
      preview_token: withDirty.preview_token,
      worktree_ids: ["wt-mock-ahead"],
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
  const applied = await host.call("worktree/cleanup_apply", {
    preview_token: withDirty.preview_token,
    worktree_ids: ["wt-mock-clean", "wt-mock-dirty"],
  });
  expect(applied.deleted).toEqual(["wt-mock-clean", "wt-mock-dirty"]);
  expect(applied.kept).toEqual([]);
  await expect(
    host.call("worktree/cleanup_apply", {
      preview_token: withDirty.preview_token,
      worktree_ids: ["wt-mock-clean"],
    }),
  ).rejects.toMatchObject({ data: { code: "lifecycle_conflict" } });
  const after = await host.call("worktree/list", {});
  expect(after.worktrees.some((item) => item.worktree_id === "wt-mock-clean")).toBe(false);
});

test("mock host manages triggers with write-only webhook secret", async () => {
  const host = createMockHost();
  const template = {
    objective_template: "Xử lý {event_type} {repo}",
    task_title_template: "Trigger {event_id}",
    task_spec_template: "Làm:\n{untrusted_content}",
  };
  const upserted = await host.call("orch/trigger.upsert", {
    trigger: {
      id: "wh-mock",
      name: "Webhook mock",
      kind: "webhook",
      workspace_id: "ws-mock",
      webhook: {},
      template,
      allowed_actors: ["alice"],
    },
    webhook_secret: "0123456789abcdef",
  });
  expect(upserted.trigger.id).toBe("wh-mock");
  expect(upserted.trigger.has_secret).toBe(true);
  expect(upserted.trigger.updated_ms).toBeGreaterThan(0);
  const listed = await host.call("orch/trigger.list", {});
  expect(listed.triggers.map((item) => item.id)).toEqual(["wh-mock"]);
  expect(listed.states.map((item) => item.trigger_id)).toEqual(["wh-mock"]);
  const polled = await host.call("orch/trigger.poll", { trigger_id: "wh-mock" });
  expect(polled.status).toBe("not_modified");
  await expect(
    host.call("orch/trigger.upsert", {
      trigger: {
        id: "wh-mock-2",
        name: "No secret",
        kind: "webhook",
        workspace_id: "ws-mock",
        webhook: {},
        template,
        allowed_actors: ["alice"],
      },
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
  const removed = await host.call("orch/trigger.remove", { trigger_id: "wh-mock" });
  expect(removed.removed).toBe(true);
  const empty = await host.call("orch/trigger.list", {});
  expect(empty.triggers).toEqual([]);
});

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

test("mock host returns valid empty orch data for orchestration RPCs", async () => {
  const host = createMockHost();
  expect(await host.call("orch/run.list", {})).toEqual({ runs: [] });
  const got = await host.call("orch/run.get", { run_id: "run_mock" });
  expect(got.run.id).toBe("run_mock");
  expect(got.tasks).toEqual([]);
  expect(got.dispatches).toEqual([]);
  expect(got.gates).toEqual([]);
  expect(await host.call("orch/task.list", { run_id: "run_mock" })).toEqual({ tasks: [] });
  const stopped = await host.call("orch/worker.stop", {
    dispatch_id: "disp_mock",
    request_id: "req-1",
  });
  expect(stopped.dispatch.id).toBe("disp_mock");
  expect(stopped.dispatch.state).toBe("pending");
  const abandoned = await host.call("orch/worker.abandon", {
    dispatch_id: "disp_mock",
    request_id: "req-5",
  });
  expect(abandoned.dispatch.id).toBe("disp_mock");
  const retried = await host.call("orch/worker.retry", {
    dispatch_id: "disp_mock",
    request_id: "req-2",
  });
  expect(retried.dispatch.id).toBe("disp_mock");
  const gate = await host.call("orch/gate.resolve", {
    gate_id: "gate_mock",
    resolution: "main",
    request_id: "req-3",
  });
  expect(gate.gate.id).toBe("gate_mock");
  expect(gate.gate.resolution).toBe("main");
  expect(gate.gate.state).toBe("resolved");
  const reply = await host.call("orch/message.reply", {
    message_id: "msg_mock",
    body: "hello",
    request_id: "req-4",
  });
  expect(reply.message.id).toBe("msg_mock");
  expect(reply.message.body).toBe("hello");
  expect(await host.call("orch/message.list", { run_id: "run_mock", unread_only: true })).toEqual({
    messages: [],
  });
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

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

test("mock host exposes the F1 stubs for budgets, ollama and browser", async () => {
  const host = createMockHost();
  const budgets = await host.call("budgets/status", {});
  expect(budgets).toEqual({ budgets: [] });

  const settings = await host.call("settings/get", {});
  await host.call("settings/update", {
    settings: {
      ...settings.settings,
      budgets: [
        {
          id: "daily",
          scope: "total",
          period: "day",
          limit_usd: "5",
        },
      ],
    },
  });
  const withBudget = await host.call("budgets/status", {});
  expect(withBudget.budgets).toEqual([
    {
      id: "daily",
      scope: "total",
      period: "day",
      limit_usd: "5",
      spent_usd: "0",
      reserved_usd: "0",
      state: "ok",
    },
  ]);

  expect(await host.call("ollama/status", {})).toEqual({ running: false, loaded: [] });
  expect(await host.call("providers/test", { provider_id: "nvidia" })).toEqual({
    ok: false,
    error_code: "not_implemented",
  });
  expect(await host.call("browser/status", {})).toEqual({
    installed: false,
    profile_exists: false,
    running: false,
    runs: [],
  });
});

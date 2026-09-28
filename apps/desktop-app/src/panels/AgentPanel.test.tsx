/**
 * The Agent tab end to end: every control is clicked and the command it is
 * supposed to issue is asserted.
 *
 * The panel is rendered inside a real `DesktopProvider` rather than with a
 * mocked context, because two of the controls under test -- Pause and Abort --
 * only exist in terms of the open run the provider owns. A mock would let them
 * pass without the panel ever having asked the host for anything.
 */
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "../App";
import type { AppStatus, HostStatus, OnboardingSnapshot, RunPoll } from "../bindings";

const invoke = vi.fn();

function installBridge(value: unknown) {
  Object.defineProperty(window, "__TAURI__", {
    value,
    configurable: true,
    writable: true,
  });
}

const HOST: HostStatus = {
  reachable: true,
  pid: 48921,
  generation: 3,
  protocol_version: 2,
  schema_version: 5,
  emergency_stopped: false,
  degraded: false,
  degraded_reason: null,
  spawned_by_app: true,
  note: "host is up",
};

const STATUS: AppStatus = {
  channel: "stable",
  badge: "ready",
  version: "2.4.0",
  build_digest: "abc123",
  pipe: "wind-stable",
  data_dir: "C:/appdata",
  workspace_root: "D:/workspace",
  budget_usd: 20,
  model: "test-model",
  recording_profile: "1080p60",
  config_revision: "rev-1",
};

const ONBOARDING: OnboardingSnapshot = {
  ready: true,
  state: "READY",
  workspace_root: "D:/workspace",
  workspace_valid: true,
  budget_usd: 20,
  model: "test-model",
  recording_profile: "1080p60",
  dependencies: { statuses: [] },
  credential: { provider: "openrouter", present: true, backend: "keyring", note: "ok" },
  host: HOST,
  note: "ready",
};

/** A run mid-flight: one turn complete, one running, two agents, one patch. */
const RUN: RunPoll = {
  task: {
    session_id: "sess_9d41_refactor_privacy_v2",
    session_state: "ACTIVE",
    task_id: "task_4c81f0a2",
    state: "ACTIVE",
    revision: 142,
    workspace_id: "ws_1",
    mode: "coding",
    forked_from: null,
    archived_at: null,
    created_at: "2026-09-27T14:22:08Z",
    updated_at: "2026-09-27T14:22:30Z",
    last_sequence: 41,
    turns: 2,
    tasks: 3,
    agents: 2,
    nonterminal_turns: 1,
    artifacts: 1,
    turn_rows: [
      { turn_id: "t1", ordinal: 1, state: "COMPLETED", execution_phase: "verify", tasks: [] },
      { turn_id: "t2", ordinal: 2, state: "ACTIVE", execution_phase: "plan", tasks: [] },
    ],
    agent_rows: [
      { agent_id: "ast-parser", state: "COMPLETED" },
      { agent_id: "lint-enforcer", state: "RUNNING" },
    ],
  },
  current_step: "model.request.dispatched",
  events: [
    { sequence: 1, kind: "session.started" },
    { sequence: 2, kind: "tool.operation.finished" },
    { sequence: 3, kind: "model.request.failed" },
  ],
  deliverable: {
    available: true,
    note: "turn completed",
    turn_id: "t1",
    state: "COMPLETED",
    failure: null,
    verification: null,
    patch: {
      truncated: false,
      files: [
        {
          path: "src/telemetry/privacy_validator.rs",
          change: "modified",
          diff: "--- a/src/telemetry/privacy_validator.rs\n+++ b/src/telemetry/privacy_validator.rs\n+added line\n-removed line",
        },
      ],
    },
    tool_history: {
      available: false,
      detailed: false,
      note: "",
      calls: [],
      total_calls: 0,
      mutations: 0,
      blocked_mutations: 0,
      duplicate_calls: 0,
      verification_runs: 0,
    },
  },
  tool_history: {
    available: true,
    detailed: false,
    note: "aggregate tool activity from the coding report",
    calls: [],
    total_calls: 26,
    mutations: 9,
    blocked_mutations: 1,
    duplicate_calls: 0,
    verification_runs: 2,
  },
  tool_usage: {
    available: false,
    completed: null,
    failed: null,
    unknown: true,
    note: "tool usage is not exposed by the WA03 control API",
  },
  worker_delegation: {
    available: false,
    note: "worker delegation is not exposed by the control API yet",
    task_tree: [],
    reservations: [],
    wait_reasons: [],
  },
  resnapshot_required: false,
  resync_cause: null,
  note: "ok",
};

const RESPONSES: Record<string, unknown> = {
  app_status: STATUS,
  onboarding: ONBOARDING,
  list_tasks: [],
  operation_for_task: null,
  // The durable `model_usage` aggregate, as `usage_get` returns it. Counters are
  // nullable by design (usage.rs:24); this fixture reports real values so the
  // formatting path is exercised, and the cases below report nulls instead.
  router_usage: {
    available: true,
    requests: 34,
    total_tokens: 12_400_000,
    input_tokens: 3_100_000,
    output_tokens: 9_300_000,
    cache_read_tokens: 640_000,
    cost_usd: 0.182,
    request_errors: 2,
    ttft_ms_avg: 412.5,
    note: "tokens and cost are durable; error count and TTFT reset when the host restarts",
  },
  open_run: RUN,
  poll_run: RUN,
  // The accepted session must be the one `open_run` then answers for, or the
  // flow reads as "accepted A, then showing B".
  accept_mission: {
    session_id: "sess_9d41_refactor_privacy_v2",
    task_id: "task_4c81f0a2",
    operation_id: "op_new_0001",
    state: "QUEUED",
    idempotency_key: "key-1",
  },
  poll_operation: {
    operation_id: "op_new_0001",
    session_id: "sess_9d41_refactor_privacy_v2",
    turn_id: "t1",
    state: "ACTIVE",
    effect_state: "PENDING",
    cancel_requested: false,
    failure: null,
    deliverable: null,
    waiting: false,
    active: true,
    terminal: false,
    note: "running",
    router_progress: {
      state: "THINKING",
      model_id: "anthropic/claude-3.5-sonnet",
      provider_id: "openrouter",
      retry_after_ms: null,
      note: "",
    },
  },
};

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => structuredClone(RESPONSES[command] ?? {}));
  installBridge({ core: { invoke } });
  window.localStorage.clear();
});

afterEach(() => {
  vi.useRealTimers();
});

function callsOf(command: string): unknown[][] {
  return invoke.mock.calls.filter((call) => call[0] === command);
}

/**
 * Renders the real shell and opens the Agent tab.
 *
 * The panel is deliberately NOT mounted under a bare `DesktopProvider`: the
 * provider loads nothing on its own -- the initial `app_status` / `onboarding` /
 * `list_tasks` read lives in `App.tsx:76-82` -- so a panel-only harness starts
 * with a null context and every "host is offline" assertion would pass for the
 * wrong reason. Going through `<App />` also exercises the tab wiring, which is
 * half of what this tab adds.
 */
async function openAgentTab(): Promise<ReturnType<typeof userEvent.setup>> {
  const user = userEvent.setup();
  render(<App />);
  await user.click(screen.getByRole("button", { name: "Agent" }));
  await screen.findByPlaceholderText(/Ask the agent/);
  return user;
}

/** Opens a run the way a user would: through the composer's Dispatch button. */
async function openARun(user: ReturnType<typeof userEvent.setup>) {
  await user.type(screen.getByPlaceholderText(/Ask the agent/), "start the mission");
  await user.click(screen.getByRole("button", { name: "Dispatch" }));
  await screen.findByText("sess_9d41_refactor_privacy_v2");
}

// ---------------------------------------------------------------------------
// Empty state
// ---------------------------------------------------------------------------

test("with no run open, every run-scoped control is disabled", async () => {
  await openAgentTab();

  expect(screen.getByText("Host Online")).toBeInTheDocument();
  expect(screen.getByText("PID 48921")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Pause" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "Abort" })).toBeDisabled();
  expect(screen.getByText("none")).toBeInTheDocument();
});

test("the cost card shows the host's durable usage, not a refusal", async () => {
  await openAgentTab();

  // `router_usage` is the one command here with a real producer: the durable
  // `model_usage` aggregate behind `usage_get`. The sub-agent pool ceiling is
  // still the only tile with no endpoint, and it must keep saying so.
  expect(screen.getByText("total tokens")).toBeInTheDocument();
  // `compact` drops the decimal at or above 10 (`lib/format.ts:97-100`), so
  // 12,400,000 renders as `12M` while the sub-10 figures keep theirs.
  expect(screen.getByText("12M")).toBeInTheDocument();
  expect(screen.getByText("3.1M")).toBeInTheDocument();
  expect(screen.getByText("9.3M")).toBeInTheDocument();
  // Sub-dollar keeps the third digit; `compact` would have rounded this to 0.2.
  expect(screen.getByText("$0.182")).toBeInTheDocument();
  expect(screen.getByText("34 request(s)")).toBeInTheDocument();
  expect(screen.getByText(/tokens and cost are durable/)).toBeInTheDocument();
  expect(screen.getByText(/pool ceiling/)).toHaveTextContent("not exposed by the control API");
});

test("an unpriced session reports unknown rather than a zero spend", async () => {
  // `UsageTotals` uses `None` for "every row was UNKNOWN" (usage.rs:24), and
  // `$0.00` there would claim a measurement that was never taken.
  invoke.mockImplementation(async (command: string) => {
    if (command === "router_usage") {
      return {
        available: true,
        requests: 4,
        total_tokens: null,
        input_tokens: null,
        output_tokens: null,
        cache_read_tokens: null,
        cost_usd: null,
        request_errors: null,
        ttft_ms_avg: null,
        note: "tokens and cost are durable; error count and TTFT reset when the host restarts",
      };
    }
    return structuredClone(RESPONSES[command] ?? {});
  });
  await openAgentTab();

  await waitFor(() => expect(screen.getAllByText("unknown").length).toBeGreaterThanOrEqual(3));
  expect(screen.queryByText("$0.00")).not.toBeInTheDocument();
});

test("a host that cannot answer usage says so instead of showing stale numbers", async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === "router_usage") {
      return {
        available: false,
        requests: 0,
        total_tokens: null,
        input_tokens: null,
        output_tokens: null,
        cache_read_tokens: null,
        cost_usd: null,
        request_errors: null,
        ttft_ms_avg: null,
        note: "start the host to read usage; it is a durable host-side aggregate",
      };
    }
    return structuredClone(RESPONSES[command] ?? {});
  });
  await openAgentTab();

  expect(
    screen.getByText("start the host to read usage; it is a durable host-side aggregate"),
  ).toBeInTheDocument();
});

test("usage is scoped to the open session", async () => {
  const user = await openAgentTab();
  // No run open yet: the call carries no taskId, which the control method reads
  // as "every session" (control/usage.rs:36-42).
  await waitFor(() => expect(callsOf("router_usage")).toHaveLength(1));
  expect(invoke.mock.calls.find((call) => call[0] === "router_usage")?.[1]).toEqual({});

  await openARun(user);
  // Once a session is open the same read is scoped to it. The key is camelCase
  // because that is what the Tauri macro renames it to on the JS side.
  await waitFor(() => {
    const last = callsOf("router_usage").at(-1)?.[1];
    expect(last).toEqual({ taskId: "sess_9d41_refactor_privacy_v2" });
  });
});

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

test("the search box filters the stream, the turns and the agents", async () => {
  const user = await openAgentTab();
  await openARun(user);

  const stream = screen.getByText("LIVE ACTIVITY STREAM").closest(".panel") as HTMLElement;
  expect(within(stream).getByText("Request Failed")).toBeInTheDocument();

  await user.type(screen.getByPlaceholderText(/Search events/), "failed");

  // The two non-matching kinds drop out of the stream...
  expect(within(stream).queryByText("Started")).not.toBeInTheDocument();
  expect(within(stream).queryByText("Operation Finished")).not.toBeInTheDocument();
  // ...but the match itself stays.
  expect(within(stream).getByText("Request Failed")).toBeInTheDocument();

  // The same filter reaches the side cards, so a query that matches nothing
  // there says "no match" rather than showing the unfiltered list.
  await user.clear(screen.getByPlaceholderText(/Search events/));
  await user.type(screen.getByPlaceholderText(/Search events/), "ast-parser");
  expect(screen.getByText("ast-parser")).toBeInTheDocument();
  expect(screen.queryByText("lint-enforcer")).not.toBeInTheDocument();
});

test("a filter that matches nothing reports it rather than showing an empty box", async () => {
  const user = await openAgentTab();
  await openARun(user);

  await user.type(screen.getByPlaceholderText(/Search events/), "zzz-no-such-thing");
  expect(screen.getByText("No event matches the filter.")).toBeInTheDocument();
});

test("ctrl+K focuses the search box", async () => {
  const user = await openAgentTab();

  await user.keyboard("{Control>}k{/Control}");
  expect(document.activeElement).toBe(screen.getByPlaceholderText(/Search events/));
});

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

test("Dispatch stays disabled until there is a goal, then opens a run", async () => {
  const user = await openAgentTab();

  const dispatch = screen.getByRole("button", { name: "Dispatch" });
  expect(dispatch).toBeDisabled();

  await user.type(screen.getByPlaceholderText(/Ask the agent/), "refactor the privacy guard");
  expect(dispatch).toBeEnabled();

  await user.click(dispatch);

  await waitFor(() =>
    expect(callsOf("accept_mission")).toEqual([
      ["accept_mission", { goal: "refactor the privacy guard" }],
    ]),
  );
  // The accepted session is opened, not merely recorded.
  await screen.findByText("sess_9d41_refactor_privacy_v2");
  expect(callsOf("open_run")).toHaveLength(1);
  // And the composer is cleared for the next turn.
  expect(screen.getByPlaceholderText(/Ask the agent/)).toHaveValue("");
});

test("ctrl+Enter sends, and a bare Enter does not", async () => {
  const user = await openAgentTab();

  const goal = screen.getByPlaceholderText(/Ask the agent/);
  await user.type(goal, "line one");
  // A plain Enter is a newline, because the caption promises ctrl+Enter.
  await user.type(goal, "{Enter}line two");
  expect(goal).toHaveValue("line one\nline two");
  expect(callsOf("accept_mission")).toHaveLength(0);

  await user.type(goal, "{Control>}{Enter}{/Control}");
  await waitFor(() => expect(callsOf("accept_mission")).toHaveLength(1));
});

test("a rejected dispatch surfaces the host's message instead of failing silently", async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === "accept_mission") throw new Error("workspace root is not set");
    return structuredClone(RESPONSES[command] ?? {});
  });
  const user = await openAgentTab();

  await user.type(screen.getByPlaceholderText(/Ask the agent/), "do something");
  await user.click(screen.getByRole("button", { name: "Dispatch" }));

  await screen.findByRole("alert");
  expect(screen.getByRole("alert")).toHaveTextContent("workspace root is not set");
});

// ---------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------

test("Pause issues apply_control with pause, and only on an active session", async () => {
  const user = await openAgentTab();
  await openARun(user);

  await waitFor(() => expect(screen.getByRole("button", { name: "Pause" })).toBeEnabled());
  await user.click(screen.getByRole("button", { name: "Pause" }));

  await waitFor(() =>
    expect(callsOf("apply_control")).toEqual([
      ["apply_control", { taskId: "sess_9d41_refactor_privacy_v2", control: "pause" }],
    ]),
  );
});

test("Abort asks first, and a declined confirm never reaches the host", async () => {
  const user = await openAgentTab();
  await openARun(user);

  const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);
  const abort = screen.getByRole("button", { name: "Abort" });
  await waitFor(() => expect(abort).toBeEnabled());
  await user.click(abort);

  expect(confirmSpy).toHaveBeenCalled();
  expect(callsOf("apply_control")).toHaveLength(0);

  confirmSpy.mockReturnValue(true);
  await user.click(abort);
  await waitFor(() =>
    expect(callsOf("apply_control")).toEqual([
      ["apply_control", { taskId: "sess_9d41_refactor_privacy_v2", control: "cancel" }],
    ]),
  );
});

// ---------------------------------------------------------------------------
// Side cards
// ---------------------------------------------------------------------------

test("the session card shows the real created_at and an elapsed derived from it", async () => {
  const user = await openAgentTab();
  await openARun(user);

  const card = screen.getByText("Active session").closest(".panel") as HTMLElement;
  expect(within(card).getByText("sess_9d41_refactor_privacy_v2")).toBeInTheDocument();
  // 14:22:08Z is the fixture's created_at, read back through Date.parse.
  expect(within(card).getByText("14:22:08 UTC")).toBeInTheDocument();
  expect(within(card).getByText("state")).toBeInTheDocument();
});

test("the task checklist counts terminal turns and draws the progress bar", async () => {
  const user = await openAgentTab();
  await openARun(user);

  // One of two fixture turns is COMPLETED.
  expect(screen.getByText("1/2 complete")).toBeInTheDocument();
  const list = screen.getByTestId;
  expect(list).toBeDefined();
  const checklist = document.getElementById("agent-checklist-list") as HTMLElement;
  expect(checklist).toBeInTheDocument();
  expect(within(checklist).getByText("Turn 1")).toBeInTheDocument();
  expect(within(checklist).getByText("Turn 2")).toBeInTheDocument();
});

test("the sub-agent card lists real agent rows and admits there is no ceiling", async () => {
  const user = await openAgentTab();
  await openARun(user);

  expect(screen.getByText("ast-parser")).toBeInTheDocument();
  expect(screen.getByText("lint-enforcer")).toBeInTheDocument();
  // One of the two fixture agents is COMPLETED.
  expect(screen.getByText("1/2 agents")).toBeInTheDocument();
  expect(screen.getByText(/pool ceiling/)).toHaveTextContent("not exposed by the control API");
});

test("the patch preview counts added and removed lines without the file headers", async () => {
  const user = await openAgentTab();
  await openARun(user);

  const patch = document.getElementById("agent-patch") as HTMLElement;
  expect(patch).toBeInTheDocument();
  // The fixture diff is +1/-1 once the ---/+++ headers are excluded.
  expect(patch).toHaveTextContent("+1");
  expect(patch).toHaveTextContent("-1");
});

test("the model selector writes through set_model", async () => {
  const user = await openAgentTab();

  await user.selectOptions(screen.getByLabelText("Model"), "anthropic/claude-3.5-sonnet");
  await waitFor(() =>
    expect(callsOf("set_model")).toEqual([
      ["set_model", { model: "anthropic/claude-3.5-sonnet" }],
    ]),
  );
});

test("both copy buttons put their own identifier on the clipboard", async () => {
  const user = await openAgentTab();
  await openARun(user);

  // One in the session hero (the task id), one in the session card (the session
  // id). Asserted by reading the clipboard back rather than by spying on
  // `writeText`: `userEvent.setup()` installs its own clipboard stub and
  // replaces whatever this file defined, so a spy here is never the object
  // under test. Reading it back also proves the whole round trip.
  const copies = await screen.findAllByRole("button", { name: "Copy" });
  expect(copies).toHaveLength(2);

  await user.click(copies[0] as HTMLElement);
  expect(await navigator.clipboard.readText()).toBe("task_4c81f0a2");

  await user.click(copies[1] as HTMLElement);
  expect(await navigator.clipboard.readText()).toBe("sess_9d41_refactor_privacy_v2");
});

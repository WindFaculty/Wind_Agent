import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "./App";
import { HEALTH_EVERY } from "./lib/format";
import type { AppStatus, HostStatus, OnboardingSnapshot } from "./bindings";

const invoke = vi.fn();

/**
 * The bridge is declared `readonly` on `Window` because the runtime installs it
 * once. Tests still have to install it, so they go through `defineProperty`
 * rather than casting the global away.
 */
function installBridge(value: unknown) {
  Object.defineProperty(window, "__TAURI__", {
    value,
    configurable: true,
    writable: true,
  });
}

const HOST: HostStatus = {
  reachable: true,
  pid: 4242,
  generation: 7,
  protocol_version: 1,
  schema_version: 1,
  emergency_stopped: false,
  degraded: false,
  degraded_reason: null,
  spawned_by_app: true,
  note: "host is up",
};

const STATUS: AppStatus = {
  channel: "stable",
  badge: "ready",
  version: "0.1.0",
  build_digest: "abc123",
  pipe: "wind-stable",
  data_dir: "C:/appdata",
  workspace_root: "D:/workspace",
  budget_usd: 5,
  model: "test-model",
  recording_profile: "1080p60",
  config_revision: "rev-1",
};

const ONBOARDING: OnboardingSnapshot = {
  ready: true,
  state: "READY",
  workspace_root: "D:/workspace",
  workspace_valid: true,
  budget_usd: 5,
  model: "test-model",
  recording_profile: "1080p60",
  dependencies: { statuses: [] },
  credential: { provider: "openrouter", present: true, backend: "keyring", note: "ok" },
  host: HOST,
  note: "ready",
};

/**
 * One fixture per command. A single shared payload would make `onboarding`
 * resolve to an `AppStatus` and every `onboarding.host.*` read would throw --
 * which is what a first draft of this file did.
 */
const RESPONSES: Record<string, unknown> = {
  app_status: STATUS,
  onboarding: ONBOARDING,
  list_tasks: [],
  grants: {
    available: true,
    note: "",
    tool_policy: "deny-by-default",
    pending: [],
  },
  settings_snapshot: {
    ...STATUS,
    app_version: STATUS.version,
    privacy_mode: "local_only",
    host: HOST,
    router: { configured: false, reachable: false, endpoint: null, pid: null, note: "no router" },
    tool_policy: { default: "deny" },
    grants: {},
  },
  integration_status: { available: false, note: "not exposed yet", integrations: [] },
};

beforeEach(() => {
  invoke.mockReset();
  // A fresh object per call, because that is what a real IPC gives: the payload
  // is deserialised from JSON on every response. Handing back the cached fixture
  // makes every `setX(await call(...))` bail out on `Object.is`, so the component
  // never re-renders and an entire class of re-render defect stays invisible to
  // this file. A clone costs nothing and keeps the boundary honest.
  invoke.mockImplementation(async (command: string) => structuredClone(RESPONSES[command] ?? {}));
  installBridge({ core: { invoke } });
  window.localStorage.clear();
});

// The remount test fakes the clock, and a fake clock left armed would starve
// every `findBy*` after it.
afterEach(() => {
  vi.useRealTimers();
});

function callsOf(command: string): number {
  return invoke.mock.calls.filter((call) => call[0] === command).length;
}

test("renders every tab from ui/index.html:29-33", () => {
  render(<App />);
  for (const label of ["Setup", "Mission", "Tasks", "Run", "Settings"]) {
    expect(screen.getByRole("button", { name: label })).toBeInTheDocument();
  }
});

test("clicking a tab switches the panel", async () => {
  const user = userEvent.setup();
  render(<App />);

  expect(screen.getByRole("heading", { name: "Setup" })).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: "Settings" }));
  expect(screen.getByRole("heading", { name: "Settings" })).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: "Setup" })).not.toBeInTheDocument();
});

test("shows the version from the app_status command", async () => {
  render(<App />);
  expect(await screen.findByText(/0\.1\.0/)).toBeInTheDocument();
  expect(invoke).toHaveBeenCalledWith("app_status", undefined);
});

test("a failed command surfaces its message instead of blanking the app", async () => {
  invoke.mockRejectedValue("host client is not connected");
  render(<App />);
  expect(await screen.findByText(/host client is not connected/)).toBeInTheDocument();
});

test("the header reads the host and onboarding state from their own commands", async () => {
  const { container } = render(<App />);
  // `host: pid 4242` appears in the header and again on the Setup panel, so
  // the assertion is scoped to the header. The two states come from two
  // different payloads and the header must not read one where the other
  // belongs.
  const header = container.querySelector(".header-status") as HTMLElement;
  await waitFor(() => expect(header.textContent).toContain("host: pid 4242"));
  await waitFor(() => expect(header.textContent).toContain("READY"));
  expect(header.querySelector("#channel-badge")?.textContent).toBe("stable");
  expect(header.querySelector("#digest-line")?.textContent).toContain("0.1.0");
});

/**
 * `ui/core.js:56-61` cleared the error line inside `call` itself, so the banner
 * was last-write-wins: any success dismissed the last failure.
 *
 * The port dropped that, and nothing caught it because every other test either
 * let all commands succeed or let all of them fail -- never a failure followed
 * by a success. The symptom is a red banner that outlives the outage and then
 * follows the user across all five tabs, blaming whatever command failed last.
 */
test("a later successful command dismisses the error banner", async () => {
  const user = userEvent.setup();
  let grantsBroken = true;
  invoke.mockImplementation(async (command: string) => {
    if (command === "grants" && grantsBroken) {
      grantsBroken = false;
      throw new Error("approval queue is unreadable");
    }
    return RESPONSES[command] ?? {};
  });

  const { container } = render(<App />);
  // Wait for the launch reads to finish first. They are an async chain in
  // `App.tsx`, and every one of them succeeds -- which under last-write-wins
  // clears whatever error a later failure set. Clicking mid-chain would race
  // the very behaviour this test is pinning.
  await waitFor(() => expect(container.textContent).toContain("0.1.0"));

  await user.click(screen.getByRole("button", { name: "Tasks" }));

  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("approval queue is unreadable");

  // The host is healthy again; the next command it answers must clear the banner.
  grantsBroken = false;
  await user.click(screen.getByRole("button", { name: "Refresh tasks" }));
  await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
});

/**
 * `ui/commands.js:142-149` inserted the restore notice as a detached node with
 * no id, precisely so it was not the empty-state line. The port gave it
 * `id="run-empty"`, putting two elements under one id -- which no
 * `getElementById` can disambiguate, and which no test caught because the
 * restore path needs a remembered session the host does not list.
 */
test("a forgotten run notice does not collide with the empty-state line", async () => {
  const user = userEvent.setup();
  window.localStorage.setItem(
    "windagent.active-run.v1",
    JSON.stringify({ session_id: "sess-gone", operation_id: "op-gone", saved_at: 1 }),
  );

  const { container } = render(<App />);
  await waitFor(() => expect(container.textContent).toContain("0.1.0"));
  await user.click(screen.getByRole("button", { name: "Run" }));

  await waitFor(() => expect(container.querySelector("#run-notice")).not.toBeNull());
  expect(container.querySelector("#run-notice")).toHaveTextContent("no longer on this host");
  expect(container.querySelectorAll("#run-empty")).toHaveLength(1);
  expect(container.querySelectorAll("#run-notice")).toHaveLength(1);
});

/**
 * `GrantsView.available: false` means the queue could not be read, not that it
 * is empty -- the comment on the type says this view "must never be rendered as
 * an empty queue". `ui/commands.js:73-79` hid the approvals panel outright and
 * printed the hint in its place. The port rendered the panel anyway, headed
 * "Waiting for approval" over an empty count, and printed the note twice.
 */
test("an unreadable approval queue replaces the panel instead of showing it empty", async () => {
  const user = userEvent.setup();
  invoke.mockImplementation(async (command: string) =>
    command === "grants"
      ? {
          available: false,
          note: "approval queue is unreadable",
          tool_policy: "deny-by-default",
          pending: [],
        }
      : RESPONSES[command] ?? {},
  );

  const { container } = render(<App />);
  await waitFor(() => expect(container.textContent).toContain("0.1.0"));
  await user.click(screen.getByRole("button", { name: "Tasks" }));

  await waitFor(() => expect(container.querySelector("#grants-notice")).not.toBeNull());
  expect(container.querySelector("#approvals-panel")).toBeNull();

  // The note belongs to the replacement line, and appears exactly once -- the
  // port printed it in the panel head and again inside the list.
  const notice = container.querySelector("#grants-notice");
  const occurrences = notice?.textContent?.split("approval queue is unreadable").length ?? 0;
  expect(occurrences).toBe(2);
});

/**
 * React reconciles by element *type*, and the panel registry was first declared
 * inside `Shell`. That made every entry a new function on every render, so
 * `<Panel />` changed type whenever the shell re-rendered and React unmounted
 * and remounted the whole panel.
 *
 * The shell re-renders whenever the provider publishes, and the idle host beat
 * publishes `onboarding` every 5s for as long as the window is open
 * (`ui/app.js:257`). So the active panel was torn down and rebuilt several times
 * a second, and a remount discards all of its local state: type a goal into the
 * Mission form, wait five seconds, and the field is empty again.
 *
 * Both halves are asserted -- the call count, because it is what a mount effect
 * does, and the typed text, because that is what the user actually loses. The
 * call count is also why the error-banner test above was red for a while: every
 * spurious `grants` call succeeded, and a success clears the banner.
 */
test("the active panel is not remounted when shared state changes underneath it", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  render(<App />);
  await screen.findByText(/0\.1\.0/);

  await user.click(screen.getByRole("button", { name: "Mission" }));
  const goal = screen.getByLabelText("Goal") as HTMLTextAreaElement;
  await user.type(goal, "fix the bug in bug.txt");
  expect(goal.value).toBe("fix the bug in bug.txt");

  // Three host beats, 15 seconds of clock, and the provider has republished
  // `onboarding` three times under the panel -- on top of the one read the
  // launch chain did at mount (`App.tsx` init).
  await act(async () => {
    await vi.advanceTimersByTimeAsync(HEALTH_EVERY * 3);
  });
  expect(callsOf("onboarding")).toBe(4);

  // The panel held on to what was typed into it.
  expect((screen.getByLabelText("Goal") as HTMLTextAreaElement).value).toBe(
    "fix the bug in bug.txt",
  );

  // And the same for a mount effect: `grants` is read on mount (`ui/app.js:7`),
  // so three remounts would have been three reads of the approval queue.
  await user.click(screen.getByRole("button", { name: "Tasks" }));
  await waitFor(() => expect(callsOf("grants")).toBe(1));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(HEALTH_EVERY * 3);
  });
  expect(callsOf("grants")).toBe(1);
});

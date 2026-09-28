/**
 * The poll loop, which is the one piece of the renderer with no type protecting
 * it: nothing about `setTimeout` in a `useEffect` is checked by `tsc`, and the
 * effect's dependency list looked correct while the loop never ran.
 *
 * The defect this file exists for: the effect body read `operationIdRef` and
 * `openTaskRef` to decide whether to start ticking, and both deps it declared
 * were stable `useCallback`s. So the body ran exactly once, at mount, when
 * nothing was open -- and opening a run from the Tasks tab changed a ref, which
 * re-renders nothing. The Run tab showed one snapshot and then went stale
 * forever, with every test still green. `polling`, derived from state, is what
 * arms the loop now.
 *
 * The clock is faked because the loop is a timer; `shouldAdvanceTime` keeps
 * Testing Library's `findBy*` waiters alive, since they poll on a timer too and
 * a fully frozen clock starves them.
 *
 * Measured while porting, and kept here because the answer decides whether the
 * run tree needs memoising: on a 531-node run view (40 turns x 2 task rows, 12
 * agents, 200 events, 200 tool receipts) a poll tick returning a byte-identical
 * payload still re-renders the whole subtree once, at 6-9 ms against a 1500 ms
 * budget -- about 0.5%. The old renderer rewrote the same subtree with
 * `innerHTML` on every tick (`ui/render.js:161-206`), so this is not a
 * regression. Structural sharing is not worth it: deep-comparing a payload that
 * size to skip a 6 ms render is a worse trade, and a comparison that missed a
 * change would show a stale run -- the exact failure the first test here exists
 * to prevent.
 */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { DesktopProvider, useDesktop } from "./desktop";
import { HEALTH_EVERY, POLL_MIN } from "./format";

const invoke = vi.fn();

function wireTask(overrides: Record<string, unknown> = {}): unknown {
  return {
    session_id: "sess_9d41a7b2c",
    session_state: "ACTIVE",
    task_id: "task_4c81f0a2",
    state: "ACTIVE",
    revision: 142,
    workspace_id: "ws_1",
    mode: "coding",
    forked_from: null,
    archived_at: null,
    created_at: "2026-09-27T00:00:00Z",
    updated_at: "2026-09-27T00:01:00Z",
    last_sequence: 88,
    turns: 0,
    tasks: 0,
    agents: 0,
    nonterminal_turns: 0,
    artifacts: 0,
    ...overrides,
  };
}

function wireRun(state: string, step: string): unknown {
  return {
    task: wireTask({ session_state: state }),
    current_step: step,
    events: [],
    deliverable: null,
    tool_history: {
      available: true,
      detailed: false,
      note: "",
      calls: [],
      total_calls: 0,
      mutations: 0,
      blocked_mutations: 0,
      duplicate_calls: 0,
      verification_runs: 0,
    },
    tool_usage: { available: false, completed: null, failed: null, unknown: false, note: "" },
    worker_delegation: { available: false, note: "", task_tree: [], reservations: [], wait_reasons: [] },
    resnapshot_required: false,
    resync_cause: null,
    note: "",
  };
}

const ONBOARDING = {
  ready: true,
  state: "READY",
  workspace_root: "D:/workspace",
  workspace_valid: true,
  budget_usd: 5,
  model: "test-model",
  recording_profile: "1080p60",
  dependencies: { statuses: [] },
  credential: { provider: "openrouter", present: true, backend: "keyring", note: "ok" },
  host: {
    reachable: true,
    pid: 4242,
    generation: 7,
    protocol_version: 1,
    schema_version: 1,
    emergency_stopped: false,
    degraded: false,
    degraded_reason: null,
    spawned_by_app: true,
    note: "",
  },
  note: "ready",
};

function countOf(command: string): number {
  return invoke.mock.calls.filter((call) => call[0] === command).length;
}

/** The interval between each pair of consecutive samples. */
function gapsOf(samples: number[]): number[] {
  return samples.slice(1).map((value, index) => value - (samples[index] ?? 0));
}

/** A button is the honest way in: it goes through the same `openRun` the Tasks tab uses. */
function Harness() {
  const { openRun, run, openTaskId } = useDesktop();
  return (
    <div>
      <button type="button" onClick={() => void openRun("sess_9d41a7b2c")}>
        open
      </button>
      <p data-testid="open">{openTaskId ?? "none"}</p>
      <p data-testid="step">{run ? run.current_step : "none"}</p>
    </div>
  );
}

beforeEach(() => {
  window.localStorage.clear();
  Object.defineProperty(window, "__TAURI__", {
    value: { core: { invoke } },
    configurable: true,
    writable: true,
  });
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case "onboarding":
        return ONBOARDING;
      case "open_run":
        return wireRun("ACTIVE", "first");
      case "poll_run":
        return wireRun("ACTIVE", `poll-${countOf("poll_run")}`);
      case "list_tasks":
        return [];
      case "operation_for_task":
        return null;
      default:
        return {};
    }
  });
});

afterEach(() => {
  vi.useRealTimers();
});

test("opening a run starts the poll loop, and it keeps polling", async () => {
  vi.useFakeTimers();
  render(
    <DesktopProvider>
      <Harness />
    </DesktopProvider>,
  );

  // Nothing is open yet, so nothing is polled. This is the state the effect
  // body saw at mount, and the state it used to be stuck on forever.
  expect(countOf("poll_run")).toBe(0);

  await act(async () => {
    screen.getByRole("button", { name: "open" }).click();
  });
  expect(countOf("open_run")).toBe(1);
  expect(countOf("poll_run")).toBe(1);

  for (let tick = 0; tick < 5; tick += 1) {
    const before = countOf("poll_run");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(POLL_MIN);
    });
    expect(countOf("poll_run")).toBe(before + 1);
  }

  // The view actually follows the host rather than showing the first snapshot.
  // Call 1 is the one `openRun` makes; the loop added five more.
  expect(countOf("poll_run")).toBe(6);
  expect(screen.getByTestId("step").textContent).toBe("poll-6");
});

test("a terminal session closes the run and stops the loop", async () => {
  vi.useFakeTimers();
  render(
    <DesktopProvider>
      <Harness />
    </DesktopProvider>,
  );

  await act(async () => {
    screen.getByRole("button", { name: "open" }).click();
  });
  expect(screen.getByTestId("open").textContent).toBe("sess_9d41a7b2c");

  invoke.mockImplementation(async (command: string) => {
    if (command === "poll_run") return wireRun("COMPLETED", "done");
    if (command === "onboarding") return ONBOARDING;
    if (command === "list_tasks") return [];
    return {};
  });

  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN);
  });
  expect(screen.getByTestId("open").textContent).toBe("none");

  const afterTerminal = countOf("poll_run");
  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN * 4);
  });
  expect(countOf("poll_run")).toBe(afterTerminal);
});

/**
 * The idle host beat. `ui/ops.js:49-60` made it a function of its own and
 * `ui/app.js:257` called it once at the end of `init()`, so with nothing open
 * the header's host state was re-read every 5s for the life of the window.
 *
 * The port folded the beat into the run loop's "nothing open" branch -- which is
 * the one condition under which the loop is not running at all. The header
 * froze at whatever the launch read returned, so a host that restarted, bumped
 * its generation or emergency-stopped was never noticed until the user happened
 * to press a button. Nothing caught it: every test here opens a run, which is
 * the branch that *does* tick.
 */
test("the idle host beat re-reads onboarding every HEALTH_EVERY with no run open", async () => {
  vi.useFakeTimers();
  render(
    <DesktopProvider>
      <Harness />
    </DesktopProvider>,
  );

  // Nothing in this tree reads onboarding -- the App shell does that at init
  // and it is not mounted here -- so any call at all is the beat doing its job.
  expect(countOf("onboarding")).toBe(0);

  await act(async () => {
    await vi.advanceTimersByTimeAsync(HEALTH_EVERY);
  });
  expect(countOf("onboarding")).toBe(1);

  // It re-arms itself rather than firing once (`ui/ops.js:59`).
  await act(async () => {
    await vi.advanceTimersByTimeAsync(HEALTH_EVERY * 2);
  });
  expect(countOf("onboarding")).toBe(3);
});

/**
 * The backoff widens on **failure only** (`ui/ops.js:41`, ported to
 * `nextPollDelay` in `lib/desktop.tsx`). A quiet poll must snap straight back to
 * `POLL_MIN`, or an idle run would drift out to the 10s ceiling and the user
 * would watch a stale view. Both halves matter and the failure half is the one
 * that gets "simplified" away.
 */
test("the backoff widens on failure and resets to POLL_MIN on the first quiet poll", async () => {
  vi.useFakeTimers();
  render(
    <DesktopProvider>
      <Harness />
    </DesktopProvider>,
  );

  // Asserting on the gap between polls rather than on a call count: the gap is
  // the property, and a count depends on how much clock each test happens to
  // advance. `Date.now()` is the faked clock.
  const at: number[] = [];
  const record = <T,>(value: T): T => {
    at.push(Date.now());
    return value;
  };

  const goodImplementation = invoke.getMockImplementation();
  invoke.mockImplementation(async (command: string) => {
    if (command === "poll_run") return record(await (goodImplementation?.(command) ?? {}));
    return (await goodImplementation?.(command)) ?? {};
  });

  await act(async () => {
    screen.getByRole("button", { name: "open" }).click();
  });
  expect(at).toHaveLength(1);

  // Two failing polls widen the interval: 1500, then 1500 * 1.5.
  invoke.mockImplementation(async (command: string) => {
    if (command === "poll_run") {
      record({});
      throw new Error("host is not connected");
    }
    return (await goodImplementation?.(command)) ?? {};
  });

  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN);
  });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN);
  });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN);
  });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN);
  });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(POLL_MIN);
  });
  // 7500ms of clock covers polls at 1500, 3750 and 7125.
  expect(gapsOf(at).slice(0, 3)).toEqual([POLL_MIN, 2250, 3375]);

  // Recover. The next attempt is still on the widened clock and it succeeds --
  // which is what must snap the interval back to POLL_MIN.
  invoke.mockImplementation(async (command: string) => {
    if (command === "poll_run") return record(await (goodImplementation?.(command) ?? {}));
    return (await goodImplementation?.(command)) ?? {};
  });

  await act(async () => {
    await vi.advanceTimersByTimeAsync(20_000);
  });
  // The interval widened while polls were failing, and the very next gap after
  // the last widening is back to POLL_MIN. Without the reset the run would stay
  // stretched out and sit stale for ten seconds at a time.
  const gaps = gapsOf(at);
  const widened = gaps.flatMap((gap, index) => (gap > POLL_MIN ? [index] : []));
  expect(widened.length).toBeGreaterThan(0);
  const lastWidened = widened[widened.length - 1] ?? -1;
  expect(gaps[lastWidened + 1]).toBe(POLL_MIN);
});

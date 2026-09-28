/**
 * The port of `tests/ui_view_checks.js`, the hand-run script that guarded two
 * runtime bugs no Rust test could reach: a grant must render as text rather
 * than a raw JSON dump, and a task whose `turn_rows`/`agent_rows` keys are
 * absent must render `0 turn(s)` instead of throwing or leaking `undefined`.
 *
 * The fixtures are declared `unknown` and narrowed by `asTaskView`, the same
 * edge production crosses. The tempting alternative -- writing the fixture as
 * `const task: TaskView = { five fields }` -- does not compile, and its natural
 * fix, `as TaskView`, would leave the test asserting nothing while the `?? []`
 * it was written to protect sat deleted. Going through the real narrowing keeps
 * both the component and the guard under test.
 */
import { render, screen } from "@testing-library/react";
import { expect, test } from "vitest";
import { asTaskView } from "./lib/wire";
import { GrantList } from "./components/views";
import { RunSummary } from "./panels/RunPanel";
import type { GrantsView } from "./bindings";

/**
 * The real wire shape of an empty task: every field serde always writes is
 * present, and the four it is told to skip -- `turn_rows`, `agent_rows`,
 * `domain_task_id`, `domain_task_state` -- are absent entirely.
 *
 * The old fixture (`ui_view_checks.js:121-127`) declared five of the twenty-two
 * fields and got away with it only because the renderer read untyped JSON. A
 * complete fixture is what makes this test mean something: it asserts the
 * shape the host actually sends, and the only thing under test is the handling
 * of the fields that really can be missing.
 */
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

test("a task whose turn_rows key is absent renders 0 turn(s) and never `undefined`", () => {
  render(<RunSummary task={asTaskView(wireTask())} />);

  const summary = screen.getByText(/turn\(s\)/).textContent ?? "";
  expect(summary).toContain("0 turn(s)");
  expect(summary).toContain("0 agent(s)");
  expect(summary).not.toContain("undefined");
});

test("present turn_rows are rendered as their real count", () => {
  const wire = wireTask({
    turn_rows: [
      { turn_id: "turn_1", ordinal: 1, state: "ACTIVE", execution_phase: null, tasks: [] },
      { turn_id: "turn_2", ordinal: 2, state: "DONE", execution_phase: "commit", tasks: [] },
    ],
    agent_rows: [{ agent_id: "agent_1", state: "IDLE" }],
  });
  render(<RunSummary task={asTaskView(wire)} />);

  const summary = screen.getByText(/turn\(s\)/).textContent ?? "";
  expect(summary).toContain("2 turn(s)");
  expect(summary).toContain("1 agent(s)");
});

test("an explicit null in a skipped field is treated as absent, not as a value", () => {
  // Serde omits these keys rather than writing null, but a null arriving from
  // any other producer means the same thing and must not throw.
  const task = asTaskView(wireTask({ domain_task_id: null, domain_task_state: null }));
  expect(task.domain_task_id).toBeUndefined();
  expect(task.domain_task_state).toBeUndefined();
});

/**
 * `ui_view_checks.js:136-140` covered a task whose `tasks` count was missing
 * and asserted it read "unknown". That shape cannot occur: `tasks` is a plain
 * `u64` at `contract.rs:79` with no `skip_serializing_if`, so the host always
 * writes it. The port rejects it at the edge instead, and this is the check
 * that the rejection stays.
 */
test("a task with no count is rejected at the edge rather than rendered as a wrong number", () => {
  const countless = wireTask() as Record<string, unknown>;
  delete countless["tasks"];
  expect(() => asTaskView(countless)).toThrow(/task\.tasks must be a number/);
});

test("a turn_rows value of the wrong type stops the render instead of becoming an empty tree", () => {
  expect(() => asTaskView(wireTask({ turn_rows: "nope" }))).toThrow(
    /task\.turn_rows must be an array/,
  );
});

/** `ui_view_checks.js:104-111` — a known grant shape. */
const KNOWN_GRANT: unknown = {
  approval_id: "appr_7f3a91c4",
  operation_id: "op_2b1e08",
  state: "WAITING_APPROVAL",
};

test("a known grant renders as text, never as a raw record", () => {
  const view: GrantsView = {
    available: true,
    note: "",
    tool_policy: "deny-by-default",
    pending: [KNOWN_GRANT as GrantsView["pending"][number]],
  };
  const { container } = render(<GrantList view={view} />);

  expect(screen.getByText(/appr_7f3a91c4/)).toBeInTheDocument();
  expect(screen.getByText(/WAITING_APPROVAL/)).toBeInTheDocument();
  expect(container.querySelector("pre")).toBeNull();
});

test("an empty queue says so instead of rendering as a blank panel", () => {
  const view: GrantsView = {
    available: true,
    note: "",
    tool_policy: "deny-by-default",
    pending: [],
  };
  render(<GrantList view={view} />);

  expect(screen.getByText("No approval is waiting on this host")).toBeInTheDocument();
});

test("an unreadable queue is distinguished from an empty one", () => {
  // `available: false` means the queue could not be read in full, which must
  // never look like "there is nothing waiting".
  const view: GrantsView = {
    available: false,
    note: "the control API did not expose the approval queue",
    tool_policy: "deny-by-default",
    pending: [],
  };
  render(<GrantList view={view} />);

  expect(screen.queryByText("No approval is waiting on this host")).toBeNull();
  expect(screen.getByText(/did not expose the approval queue/)).toBeInTheDocument();
  expect(screen.getByText(/wind approve/)).toBeInTheDocument();
});

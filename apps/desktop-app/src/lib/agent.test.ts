/**
 * The pure derivations behind the Agent tab.
 *
 * These are the assertions that would otherwise be untestable inside a
 * component: the RFC 3339 parser, the tone table, and the diff counter. The
 * last two carry the repo's actual rule -- an absent value must read as
 * unknown, never as zero.
 */
import { expect, test } from "vitest";
import {
  NOT_EXPOSED,
  agentPool,
  agentStateTone,
  clockOf,
  diffStats,
  elapsedFrom,
  eventTail,
  eventTitle,
  eventTone,
  formatCost,
  matchesQuery,
  runClock,
  toolCallRows,
  turnProgress,
} from "./agent";
import { compact } from "./format";
import type { TaskView, ToolHistoryView } from "../bindings";

// `TaskView` is 22 fields wide, so it is built once and narrowed. `as unknown
// as TaskView` is deliberate: the fields under test here are the two optional
// row arrays, and asserting the other twenty would be asserting the type.
function task(overrides: Partial<TaskView> = {}): TaskView {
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
    turns: 2,
    tasks: 3,
    agents: 1,
    nonterminal_turns: 1,
    artifacts: 1,
    ...overrides,
  } as TaskView;
}

// ---------------------------------------------------------------------------
// Timestamps
// ---------------------------------------------------------------------------

test("elapsedFrom reads both fractional-second widths the host can send", () => {
  // `to_rfc3339_utc` trims trailing zeros, so the string is variable width and a
  // fixed-offset slice would be wrong on one of these two.
  const now = Date.parse("2026-09-27T00:20:00Z");
  expect(elapsedFrom("2026-09-27T00:00:00Z", now)).toBe("20m 00s");
  expect(elapsedFrom("2026-09-27T00:00:00.5Z", now)).toBe("19m 59s");
});

test("elapsedFrom rolls into hours and never goes negative", () => {
  const now = Date.parse("2026-09-27T02:03:04Z");
  expect(elapsedFrom("2026-09-27T00:00:00Z", now)).toBe("2h 03m 04s");
  // A host whose clock is ahead of ours must not render "-3m".
  expect(elapsedFrom("2026-09-27T09:00:00Z", now)).toBe("0m 00s");
});

test("an unparseable stamp is unknown, not epoch", () => {
  // Version skew, not a session that started in 1970.
  expect(elapsedFrom("not-a-timestamp", 0)).toBeNull();
  expect(clockOf("not-a-timestamp")).toBe("unknown");
});

test("clockOf shows UTC wall time", () => {
  expect(clockOf("2026-09-27T14:22:08Z")).toBe("14:22:08");
});

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

test("eventTone reads the trailing verb, so an unknown kind still renders", () => {
  expect(eventTone("model.response.completed")).toBe("ok");
  expect(eventTone("model.request.failed")).toBe("bad");
  expect(eventTone("tool.operation.denied")).toBe("bad");
  expect(eventTone("control.execution.waiting_approval")).toBe("warn");
  expect(eventTone("model.request.started")).toBe("info");
  // EventKind is an open string, so the next release's verb must not be `""`.
  expect(eventTone("model.request.teleported")).toBe("info");
});

test("eventTitle drops the domain prefix and titles the rest", () => {
  expect(eventTitle("model.response.completed")).toBe("Response Completed");
  expect(eventTitle("session.started")).toBe("Started");
  // A segment can be two words; the underscore is not part of the title.
  expect(eventTitle("control.execution.waiting_approval")).toBe("Execution Waiting Approval");
  // A single segment has no prefix to drop.
  expect(eventTitle("heartbeat")).toBe("Heartbeat");
});

test("eventTail keeps the newest events and reverses them", () => {
  const events = [1, 2, 3, 4, 5].map((sequence) => ({ sequence, kind: "session.started" }));
  expect(eventTail(events, 3)).toEqual([
    { sequence: 5, kind: "session.started" },
    { sequence: 4, kind: "session.started" },
    { sequence: 3, kind: "session.started" },
  ]);
  expect(eventTail(events, 99)).toHaveLength(5);
});

test("matchesQuery is case-insensitive and an empty query matches everything", () => {
  expect(matchesQuery("", "anything")).toBe(true);
  expect(matchesQuery("   ", "anything")).toBe(true);
  expect(matchesQuery("TOOL", "tool.operation.finished")).toBe(true);
  expect(matchesQuery("tool", "model.request.started")).toBe(false);
  expect(matchesQuery("42", 42)).toBe(true);
});

// ---------------------------------------------------------------------------
// Patch
// ---------------------------------------------------------------------------

test("diffStats excludes the +++/--- file headers", () => {
  const diff = [
    "--- a/src/lib.rs",
    "+++ b/src/lib.rs",
    "@@ -1,3 +1,4 @@",
    "-old line",
    "+new line",
    "+another new line",
    " context",
  ].join("\n");
  // Without the header exclusion this reads 3/2 instead of 2/1.
  expect(diffStats(diff)).toEqual({ added: 2, removed: 1 });
  expect(diffStats("")).toEqual({ added: 0, removed: 0 });
});

// ---------------------------------------------------------------------------
// Progress
// ---------------------------------------------------------------------------

test("turnProgress counts only terminal turns, and survives absent rows", () => {
  const rows = task({
    turn_rows: [
      { turn_id: "t1", ordinal: 1, state: "COMPLETED", execution_phase: "verify", tasks: [] },
      { turn_id: "t2", ordinal: 2, state: "ACTIVE", execution_phase: "plan", tasks: [] },
      { turn_id: "t3", ordinal: 3, state: "CANCELLED", execution_phase: null, tasks: [] },
    ],
  });
  expect(turnProgress(rows)).toEqual({ done: 2, total: 3 });
  // `turn_rows` is skipped, not nulled, for an empty task (contract.rs:85-89).
  expect(turnProgress(task())).toEqual({ done: 0, total: 0 });
});

test("agentPool reports the count but never invents a ceiling", () => {
  const pool = agentPool([
    { agent_id: "a1", state: "COMPLETED" },
    { agent_id: "a2", state: "RUNNING" },
    { agent_id: "a3", state: "FAILED" },
  ]);
  expect(pool.done).toBe(1);
  expect(pool.total).toBe(3);
  // WorkerRegistry.max_workers has no production caller, so there is no `5/6`.
  expect(pool.capacity).toBeNull();
});

test("agentStateTone separates a failure from a wait", () => {
  expect(agentStateTone("COMPLETED")).toBe("ok");
  expect(agentStateTone("FAILED")).toBe("bad");
  expect(agentStateTone("WAITING_TOOL")).toBe("info");
  expect(agentStateTone("PAUSED")).toBe("warn");
});

// ---------------------------------------------------------------------------
// Tool history
// ---------------------------------------------------------------------------

test("toolCallRows returns nothing rather than a misleading partial list", () => {
  // `ToolHistoryView.detailed` is false in production (deliverable.rs:227 is
  // called only from its own test), so an aggregate-only history must not be
  // rendered as "the tool never ran".
  const aggregate: ToolHistoryView = {
    available: true,
    detailed: false,
    note: "aggregate tool activity from the coding report",
    calls: [],
    total_calls: 12,
    mutations: 3,
    blocked_mutations: 1,
    duplicate_calls: 0,
    verification_runs: 2,
  };
  expect(toolCallRows(aggregate)).toEqual([]);

  const detailed: ToolHistoryView = {
    ...aggregate,
    detailed: true,
    calls: [{ tool: "search_ast", operation_id: "op_1", status: "completed", receipt: null }],
  };
  expect(toolCallRows(detailed)).toHaveLength(1);
});

test("NOT_EXPOSED is a value a test can assert, not a comment", () => {
  expect(NOT_EXPOSED).toBe("not exposed by the control API");
});

test("formatCost keeps the third digit below a dollar and drops to cents above", () => {
  // This is the one reason formatCost exists rather than reusing `compact`:
  // `compact(0.182)` rounds to `$0.2` and `compact(0.004)` to `$0`, both of which
  // erase the only number the cost card is there to show.
  expect(formatCost(0.182)).toBe("$0.182");
  expect(formatCost(0.004)).toBe("$0.004");
  expect(formatCost(12.5)).toBe("$12.50");
  expect(formatCost(0)).toBe("$0.00");
});

test("an unknown or non-finite cost is unknown, never $0.00", () => {
  // `UsageTotals` uses `None` for "every row was UNKNOWN" (usage.rs:24), and
  // NaN would otherwise stringify as "$NaN".
  expect(formatCost(null)).toBe("unknown");
  expect(formatCost(Number.NaN)).toBe("unknown");
  expect(formatCost(Number.POSITIVE_INFINITY)).toBe("unknown");
});

test("compact is the shared token formatter, and AgentPanel reuses it", () => {
  // Asserted here too because the cost card now leans on it: two independent
  // token formatters would disagree about decimals.
  expect(compact(12_400_000)).toBe("12M");
  expect(compact(3_100_000)).toBe("3.1M");
  expect(compact(640_000)).toBe("640K");
  expect(compact(0)).toBe("0");
  expect(compact(null)).toBe("unknown");
});

test("runClock renders a zero-padded minute and hundredths", () => {
  expect(runClock(0)).toBe("T+00:00:00.000");
  expect(runClock(61_500)).toBe("T+00:01:01.500");
});

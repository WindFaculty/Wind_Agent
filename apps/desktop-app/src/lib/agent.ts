/**
 * Derivations for the Agent tab. Pure functions over payloads the Tauri surface
 * already returns, so they are testable without a bridge.
 *
 * Two rules from the reference design are deliberately NOT implemented here,
 * because no command produces the data they would need and inventing a number
 * is the one failure this codebase refuses (`lib/wire.ts:18-21`):
 *
 * - token counts and spend. `budget_usd` (`core.rs:79`) is a configured
 *   ceiling, never compared against actual spend anywhere reachable.
 * - tokens-per-second throughput. `ToolUsageView.completed`/`.failed` are
 *   `Option<u64>` that `apps/desktop/src/runs.rs:152-158` always writes as
 *   `None`, so there is no denominator to compute a rate from either.
 *
 * `NOT_EXPOSED` is what those tiles render. It is a value, not a comment, so a
 * test can assert the string a user actually sees.
 */
import type { EventRecord, TaskView, ToolCallView, ToolHistoryView } from "../bindings";
import { TERMINAL_STATES } from "./format";

/** Rendered in place of a number the control API does not expose. */
export const NOT_EXPOSED = "not exposed by the control API";

/**
 * `$0.182`.
 *
 * Token counts are NOT formatted here: `compact()` in `lib/format.ts` already
 * does that, with a `suffix` and a non-finite guard, and two token formatters
 * would disagree about decimals.
 *
 * Cost is different, and that is the whole reason this function exists.
 * `compact` rounds to one decimal, which turns a real $0.182 spend into `$0.2`
 * and a $0.004 one into `$0` -- erasing the only number this card exists to
 * show. Sub-dollar spends keep their third digit; anything larger reads better
 * with cents. `null` renders as `unknown`, because `UsageTotals` uses `None` for
 * "every contributing row was UNKNOWN"
 * (`infrastructure/adapters/wind-adapters/src/persistence/model/usage.rs:24`)
 * and `$0.00` there would be a measurement that was never taken.
 */
export function formatCost(value: number | null): string {
  if (value == null || !Number.isFinite(value)) return "unknown";
  const magnitude = Math.abs(value);
  if (magnitude === 0) return "$0.00";
  return `$${value.toFixed(magnitude < 1 ? 3 : 2)}`;
}

// ---------------------------------------------------------------------------
// Elapsed time
// ---------------------------------------------------------------------------

/**
 * `TaskView.created_at` is `Timestamp::to_rfc3339_utc()`
 * (`runtime/wind-runtime/src/control/contract.rs:133`), whose fractional
 * seconds are trailing-zero trimmed, so the string is variable width
 * (`core/kernel/wind-kernel/src/time.rs:51-78`, pinned at `time.rs:122-125`).
 * `Date.parse` is the only safe reader; slicing a fixed offset is not.
 *
 * An unparseable stamp is a version skew, not a zero: it returns `null` so the
 * caller can print "unknown" rather than claiming the session started at epoch.
 */
export function elapsedFrom(stamp: string, now: number): string | null {
  const started = Date.parse(stamp);
  if (Number.isNaN(started)) return null;
  const seconds = Math.max(0, Math.floor((now - started) / 1000));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = seconds % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}h ${pad(m)}m ${pad(s)}s` : `${m}m ${pad(s)}s`;
}

/** `HH:MM:SS` in UTC, the clock form the session card shows. */
export function clockOf(stamp: string): string {
  const at = Date.parse(stamp);
  if (Number.isNaN(at)) return "unknown";
  return new Date(at).toISOString().slice(11, 19);
}

/** The `T+00:18:42.109` run counter. */
export function runClock(now: number): string {
  const pad = (n: number, w = 2) => String(n).padStart(w, "0");
  // The trailing field is milliseconds, taken straight from the sub-second
  // remainder. Scaling the whole minute remainder by 1000 overflows past three
  // digits as soon as the seconds cross 1.
  return `T+00:${pad(Math.floor((now / 60000) % 60))}:${pad(
    Math.floor((now / 1000) % 60),
  )}.${pad(now % 1000, 3)}`;
}

// ---------------------------------------------------------------------------
// Event stream
// ---------------------------------------------------------------------------

export type Tone = "info" | "ok" | "warn" | "bad";

/**
 * `EventKind` is an open string validated only as "dotted lowercase"
 * (`core/protocol/wind-protocol/src/event.rs:10-26`), so tone is derived from
 * the trailing verb rather than an enum lookup -- an unknown future kind still
 * renders instead of falling through to `undefined`.
 */
const BAD_SUFFIX = [
  "failed",
  "cancelled",
  "denied",
  "rejected",
  "interrupted",
  "quarantined",
];
const OK_SUFFIX = ["completed", "finished"];
const WARN_SUFFIX = ["waiting_approval", "waiting"];

export function eventTone(kind: string): Tone {
  const tail = kind.split(".").pop() ?? "";
  if (BAD_SUFFIX.includes(tail)) return "bad";
  if (OK_SUFFIX.includes(tail)) return "ok";
  if (WARN_SUFFIX.includes(tail)) return "warn";
  return "info";
}

/** `model.response.completed` -> `Response Completed`. */
export function eventTitle(kind: string): string {
  // Split on both separators: `control.execution.waiting_approval` is two
  // segments, one of which is itself two words, and titling the first segment
  // alone leaves `control` out of the heading.
  const parts = kind.split(".");
  const segments = parts.length > 1 ? parts.slice(1) : parts;
  return segments
    .flatMap((segment) => segment.split("_"))
    .filter(Boolean)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(" ");
}

/** Newest first, and capped: the stream is a tail, not an archive. */
export function eventTail(events: EventRecord[], limit: number): EventRecord[] {
  return events.slice(-limit).reverse();
}

/** Case-insensitive substring over kind and sequence, for the ⌘K filter. */
export function matchesQuery(query: string, ...fields: (string | number)[]): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return fields.some((field) => String(field).toLowerCase().includes(needle));
}

// ---------------------------------------------------------------------------
// Patch stats
// ---------------------------------------------------------------------------

/**
 * Line counts for the `+26 -9` badge. `+++`/`---` are the file headers, not
 * content, so both are excluded -- otherwise every hunk header inflates the
 * count by one.
 */
export function diffStats(diff: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const line of diff.split("\n")) {
    if (line.startsWith("+++") || line.startsWith("---")) continue;
    if (line.startsWith("+")) added += 1;
    else if (line.startsWith("-")) removed += 1;
  }
  return { added, removed };
}

// ---------------------------------------------------------------------------
// Turn / agent progress
// ---------------------------------------------------------------------------

/**
 * The checklist is the turn tree, because `turn_rows[].execution_phase` is the
 * only per-step phase the control API exposes (`contract.rs:94-99`).
 * `agent_rows` carries `{agent_id, state}` and nothing else
 * (`contract.rs:107-111`), so it cannot stand in for a phase.
 */
export function turnProgress(task: TaskView): { done: number; total: number } {
  const rows = task.turn_rows ?? [];
  const terminal = TERMINAL_STATES as readonly string[];
  return { done: rows.filter((row) => terminal.includes(row.state)).length, total: rows.length };
}

export function agentStateTone(state: string): Tone {
  if (state === "COMPLETED") return "ok";
  if (["FAILED", "CANCELLED"].includes(state)) return "bad";
  if (["CREATED", "READY", "PAUSED", "RECOVERING"].includes(state)) return "warn";
  return "info";
}

/**
 * `WorkerRegistry.max_workers` exists (`agent/wind-agent/src/workers/mod.rs:71-119`)
 * but has no production caller, so there is no pool ceiling to render as `5/6`.
 * The agent count is real; the denominator is not, and `null` keeps the two
 * apart on screen.
 */
export function agentPool(agentRows: { agent_id: string; state: string }[]): {
  done: number;
  total: number;
  capacity: null;
} {
  return {
    done: agentRows.filter((row) => row.state === "COMPLETED").length,
    total: agentRows.length,
    capacity: null,
  };
}

// ---------------------------------------------------------------------------
// Tool history
// ---------------------------------------------------------------------------

/** Aggregate-only history has no per-call rows; say so instead of showing none. */
export function toolCallRows(history: ToolHistoryView): ToolCallView[] {
  return history.detailed ? history.calls : [];
}

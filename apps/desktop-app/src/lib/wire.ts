/**
 * The one place the renderer accepts data it has not verified.
 *
 * `call()` in `lib/invoke.ts` returns whatever `invoke` resolves to, cast to
 * the command's declared return type. That cast is unchecked, and for most
 * payloads it is safe by construction: serde always writes every field, so a
 * missing key means the two halves are on different versions rather than a
 * legitimate wire shape.
 *
 * `TaskView` is the exception, and the reason this file exists.
 * `turn_rows` and `agent_rows` carry
 * `#[serde(default, skip_serializing_if = "Vec::is_empty")]` at
 * `runtime/wind-runtime/src/control/contract.rs:85-89`, so for an empty task
 * the host sends **no key at all**. The old renderer papered over that with
 * `?? []` at `ui/render.js:143-144`; this narrows once, at the edge, and the
 * components read a value that is known to be complete.
 *
 * Anything that is present but of the wrong type is an error, not a default.
 * Silently coercing a `string` into a `number` here would turn a control-plane
 * bug into a plausible-looking number on screen, which is the failure mode this
 * file is meant to prevent.
 */
import type { AgentSummaryView, RunPoll, TaskView, TurnTreeView } from "../bindings";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function requireString(value: unknown, field: string): string {
  if (typeof value !== "string") {
    throw new TypeError(`task.${field} must be a string, got ${typeof value}`);
  }
  return value;
}

function requireNumber(value: unknown, field: string): number {
  if (typeof value !== "number") {
    throw new TypeError(`task.${field} must be a number, got ${typeof value}`);
  }
  return value;
}

/**
 * `Option<String>` fields under a plain `Serialize` write JSON `null`, so
 * absent and null both mean "none" here.
 */
function optionalString(value: unknown, field: string): string | null {
  if (value === null || value === undefined) return null;
  if (typeof value !== "string") {
    throw new TypeError(`task.${field} must be a string or null, got ${typeof value}`);
  }
  return value;
}

/**
 * The two fields serde is told to *skip* rather than write as null
 * (`contract.rs:66, 68`). They are genuinely absent, never `null`, so they
 * narrow to `undefined` and the TypeScript side declares them optional.
 */
function skippedString(value: unknown, field: string): string | undefined {
  if (value === null || value === undefined) return undefined;
  if (typeof value !== "string") {
    throw new TypeError(`task.${field} must be a string when present, got ${typeof value}`);
  }
  return value;
}

/**
 * `turn_rows` and `agent_rows` are the fields serde is allowed to skip, and
 * only because the vec is empty. A present-but-wrong value is a real defect
 * and stops here rather than rendering as an empty tree.
 */
function optionalRows<T>(value: unknown, field: string): T[] {
  if (value === null || value === undefined) return [];
  if (!Array.isArray(value)) {
    throw new TypeError(`task.${field} must be an array when present, got ${typeof value}`);
  }
  return value as T[];
}

/**
 * Narrows a wire `RunPoll.task` to `TaskView`.
 *
 * `tasks` is required here. It is a plain `u64` at `contract.rs:79` with no
 * serde attribute, so the host always writes it and an absent count means the
 * two halves are on different versions. The old renderer printed
 * "unknown task(s)" for that case (`ui/render.js:153` via `orUnknown`); the
 * port rejects it instead, because a wrong-but-plausible count is harder to
 * notice than a failed render. `ui_view_checks.js:136-140` covered this shape
 * -- that check is now `a task without a count is rejected at the edge`, in
 * `views.test.tsx`.
 */
export function asTaskView(wire: unknown): TaskView {
  if (!isRecord(wire)) {
    throw new TypeError(`task must be an object, got ${typeof wire}`);
  }

  return {
    session_id: requireString(wire["session_id"], "session_id"),
    session_state: requireString(wire["session_state"], "session_state"),
    task_id: requireString(wire["task_id"], "task_id"),
    state: requireString(wire["state"], "state"),
    domain_task_id: skippedString(wire["domain_task_id"], "domain_task_id"),
    domain_task_state: skippedString(wire["domain_task_state"], "domain_task_state"),
    revision: requireNumber(wire["revision"], "revision"),
    workspace_id: requireString(wire["workspace_id"], "workspace_id"),
    mode: requireString(wire["mode"], "mode"),
    forked_from: optionalString(wire["forked_from"], "forked_from"),
    archived_at: optionalString(wire["archived_at"], "archived_at"),
    created_at: requireString(wire["created_at"], "created_at"),
    updated_at: requireString(wire["updated_at"], "updated_at"),
    last_sequence: requireNumber(wire["last_sequence"], "last_sequence"),
    turns: requireNumber(wire["turns"], "turns"),
    tasks: requireNumber(wire["tasks"], "tasks"),
    agents: requireNumber(wire["agents"], "agents"),
    nonterminal_turns: requireNumber(wire["nonterminal_turns"], "nonterminal_turns"),
    artifacts: requireNumber(wire["artifacts"], "artifacts"),
    turn_rows: optionalRows<TurnTreeView>(wire["turn_rows"], "turn_rows"),
    agent_rows: optionalRows<AgentSummaryView>(wire["agent_rows"], "agent_rows"),
  };
}

/**
 * The run view narrowed at the edge. Only `task` is re-checked; the other
 * fields are plain serde output that is always fully present.
 */
export function asRunPoll(wire: unknown): RunPoll {
  if (!isRecord(wire)) {
    throw new TypeError(`run poll must be an object, got ${typeof wire}`);
  }
  return { ...(wire as unknown as RunPoll), task: asTaskView(wire["task"]) };
}

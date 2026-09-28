# P02 defects

Findings fixed in this candidate. D1–D3 are the P00 audit findings that define
P02; D4 was caught by this phase's own full-sweep run 1 and fixed before the
accepted run 2.

## D1 — task execute used an in-memory workspace map with a host-root fallback (audit P1-05)

- **Symptom**: `task_execute` resolved the workspace from a process-memory
  `session → root` map that was populated on create and never rebuilt after a
  restart; a missing entry silently fell back to the host root. Executing an
  existing task after a restart could run the mission in the wrong project.
- **Root cause**: durable state (session row → workspace registry) was not the
  authority for workspace resolution; the request path used process memory.
- **Fix**: `RuntimeControl` no longer keeps a workspace map. `task_execute` and
  `mission_submit` resolve the root through `SessionFacade::workspace_root`
  (session row → `workspace_id` → registry row → canonicalize → validate).
  A missing registry row, a missing directory, or a root that now resolves to a
  different identity is a typed `WORKSPACE_UNRESOLVED` (`ErrorCode` added and
  `errors.schema.json` regenerated). Validation happens before the session state
  transition, so a rejected execute does not even start the task.
- **Verification**: P02-R1 (restart runs in the task workspace), P02-R2
  (unresolved workspace rejected, no fallback).

## D2 — the verifier reported denied checks as executed and hid the reason (audit P1-06)

- **Symptom**: the user-facing report said `exited None state=""` for a
  sandbox/policy-denied verification command, because the check was evaluated as
  executed and only exit/status/output were read.
- **Root cause**: `VerificationRunner::run_criterion` treated every
  `ToolDispatchOutcome::Completed` as an executed check; a policy-denial receipt
  carries a typed `error` and no exit evidence, and `plan::evaluate` printed the
  empty placeholders.
- **Fix**: a completed dispatch is classified before evaluation — a typed error
  (policy/sandbox denial, tool failure), a process `TIMEDOUT`/`CANCELLED`/
  `SPAWNFAILED` state, or an `ExecutionOutcome::Timeout`/`Cancelled` means the
  check did not execute (`executed = false`) and the detail carries
  `{CODE}: {message}`. `plan::evaluate` no longer prints `exited None`; a
  command that really ran and exited non-zero is still an executed, failing
  check.
- **Verification**: P02-U1 (unit), P02-R3 (real host, policy denies `exec`).

## D3 — recovery and terminal-commit failures were swallowed (audit P2-02)

- **Symptom**: `RuntimeControl::new_with_router_progress` discarded a recovery
  error with `if let Ok(..)`, worker spawn failures were dropped with
  `let _ = ..`, and the worker ignored the result of the terminal
  `finish_coding_execution`. Accepted work could stay stranded while the host
  reported READY.
- **Root cause**: durable state transitions were treated as best effort.
- **Fix**: a sticky `RuntimeHealth` gate on `WindRuntime`. Recovery, spawn and
  terminal-commit failures are recorded (first cause wins), logged as structured
  events, and the control health view reports `DEGRADED` with
  `degraded_reason`. The worker retries the terminal commit with bounded
  backoff; on failure it leaves the row non-terminal (startup recovery then
  classifies it `NEEDS_RECONCILIATION`) instead of pretending the job finished.
  A fenced write (`Ok(false)`, a newer generation already won) is not an error.
- **Verification**: P02-U2 (degraded health after failed recovery), P02-U3
  (terminal-commit failure is retried and surfaced).

## D4 — model request ids collided after a restart in the same second (found by this phase's G5 run 1)

- **Symptom**: full-sweep run 1 failed
  `p01_a07_takeover_requeues_and_fences_the_stale_generation` with
  `UNIQUE constraint failed: model_requests.request_id` when the takeover
  resumed the accepted turn.
- **Root cause**: `AgentRuntime::next_request_id` built ids from
  `mreq_{unix_seconds}_{counter}` with a per-instance counter starting at 0.
  A host restart inside the same second regenerated the crashed process's id
  (`mreq_<second>_0`), so the resumed turn's insert collided with the durable
  row of the interrupted request and the turn failed instead of running.
- **Fix**: the model request id is now
  `mreq_{unix_seconds}_{process_id}_{counter}` with a process-wide monotonic
  counter, so both a restarted process and a re-opened runtime inside the same
  process continue the sequence instead of restarting it. (The interrupted row
  itself is left untouched; nothing is replayed.)
- **Verification**: P02-U4 (unit); the full sweep run 2 is clean, and the P01
  crash/takeover suite passes (outputs/g4-p01-execution-lifecycle.log). The
  failing run is preserved at
  `logs/full-regression.run1-flake.raw.log` / `.counts.txt`.

No other defect was found in P02 scope.

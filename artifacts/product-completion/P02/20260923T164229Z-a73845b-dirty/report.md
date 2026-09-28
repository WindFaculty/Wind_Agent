# P02 handover — durable execution correctness

- **Phase**: P02 (plan `Plan_v1.md` §PHASE 02)
- **Run ID**: `20260923T164229Z-a73845b-dirty`
- **Source base SHA**: `df83f940be90b21c2802b9df7e49e3885aa353f8` (P00 audit baseline)
- **Candidate SHA**: `a73845b93959c0d5910cd198b4032a3a0d9144ae` (P02 source changes uncommitted on top; evidence is the only untracked addition)
- **Candidate branch**: `integration/p00-baseline`
- **Verdict**: `PASS` — the four P02 defect classes are fixed, unit and real-host acceptance pass, and the full regression is clean.

## 1. Problem

The P00 audit named three durable-execution defects (P1-05, P1-06, P2-02) and
the plan added the terminal-commit rule:

1. `task_execute` resolved the workspace from an in-memory map with a host-root
   fallback; after a restart a task could run in the wrong project.
2. The verifier reported sandbox/policy-denied checks as `executed = true` and
   evaluated empty exit evidence (`exited None state=""`), hiding `POLICY_DENIED`.
3. Startup recovery, worker spawn and terminal-commit failures were discarded
   (`if let Ok(..)`, `let _ = ..`), so accepted work could be stranded while the
   host reported READY.
4. A worker treated a job as complete even when its terminal delivery was not
   committed.

The phase's own full-sweep run 1 then exposed a fourth, pre-existing restart
defect: model request ids (`mreq_{second}_{counter}`) collided when a host
restarted inside the same second, so a resumed turn died on a
`model_requests.request_id` UNIQUE violation (D4).

## 2. Production changes in P02

| Change | Path | Type |
|---|---|---|
| `ErrorCode::WORKSPACE_UNRESOLVED` (NotFoundError) + schema/docs regen | `kernel/wind-kernel/src/error.rs`, `schemas/errors.schema.json`, `docs/contracts/errors.md` | kernel/contract |
| Durable workspace resolution: session row → `workspace_id` → registry → canonicalize → validate; `InvalidRoot` maps to `WORKSPACE_UNRESOLVED` | `runtime/wind-runtime/src/composition/core_modules.rs`, `facade/sessions.rs` | runtime |
| In-memory workspace map + host-root fallback removed; `task_execute`/`mission_submit` resolve from durable state before any state transition | `runtime/wind-runtime/src/control/handler.rs` | runtime |
| Sticky `RuntimeHealth`; recovery/spawn/terminal-commit failures recorded and reported as `DEGRADED` | `runtime/wind-runtime/src/composition/health.rs`, `runtime_builder.rs`, `control/contract.rs`, `control/handler.rs` | runtime |
| Worker: claim errors surfaced; terminal commit retried with backoff and never silently dropped; fenced writes are not errors | `runtime/wind-runtime/src/control/execution.rs` | runtime |
| Verifier: denied/launch-failed/timed-out/cancelled checks are `executed = false` with the typed reason; no `exited None` placeholder | `capabilities/agent/wind-agent/src/verification/runner.rs`, `verification/plan.rs` | agent |
| Model request ids are restart-safe (`mreq_{second}_{pid}_{process-monotonic counter}`) | `capabilities/agent/wind-agent/src/execution/model_step.rs`, `facade.rs` | agent |
| Desktop health double updated for the new fields | `apps/desktop/src/testing.rs` | desktop |
| P02 acceptance suite (4 real-host/in-process tests) | `tests/system/p02_durable_execution.rs`, `apps/host/Cargo.toml` | tests |

## 3. Acceptance results

| ID | Attribute | Expected | Actual | Verdict | Evidence |
|---|---|---|---|---|---|
| P02-U1 | UNIT | A denied check is not executed and names `POLICY_DENIED` | `executed = false`, detail contains `POLICY_DENIED`, policy evidence kept, no `exited None` | PASS | `outputs/g4-verifier-denial.log` |
| P02-U2 | UNIT | A failed startup recovery reports DEGRADED | health `status = DEGRADED`, `degraded = true`, reason recorded | PASS | `outputs/g4-recovery-degraded.log` |
| P02-U3 | UNIT | An uncommittable terminal delivery is retried then surfaced | runtime degraded with the operation id; row left non-terminal | PASS | `outputs/g4-recovery-degraded.log` |
| P02-U4 | UNIT | Model request ids survive a same-second restart | restart/later-second/in-process cases all distinct | PASS | `logs/g3-unit-component.log` |
| P02-R1 | REAL | Post-restart execute runs in the task workspace | workspace B fixed, patch named `bug.txt`, host root A untouched | PASS | `outputs/g4-p02-durable-execution.log` |
| P02-R2 | REAL | Unresolvable workspace rejected, no fallback | typed `WORKSPACE_UNRESOLVED`; task stayed CREATED with 0 turns; host root untouched | PASS | same |
| P02-R3 | REAL | Denied verification delivered as not-executed | policy denies `exec`; mission FAILED with `executed = false` + `POLICY_DENIED` | PASS | same |
| P02-R4 | REAL | Crash between verifier and terminal commit resumes in place | NEEDS_RECONCILIATION → resolved COMPLETED, generation 1, turns 1, no duplicate effect | PASS | same |
| P02-REG-FULL | PROCESS | Clean full regression | 213 targets, **1767 passed / 0 failed / 9 ignored**, exit 0 | PASS | `logs/full-regression.counts.txt` |

## 4. Gate record (plan §Quy tắc nghiệm thu)

| Gate | Required evidence | P02 result |
|---|---|---|
| G1 | `cargo check --workspace --locked` | PASS (exit 0) |
| G2 | Architecture dependency tests | PASS; `wind-architecture-tests` 16 tests; schema drift PASS (7 artifacts); dependency self-test PASS |
| G3 | Unit / component | PASS; kernel 72, agent 60, desktop 45, protocol 12, adapters 10, runtime lib 40 |
| G4 | Real Windows acceptance | PASS; real `wind-host` crash/restart over the named pipe, real policy engine, real SQLite, real tool pipeline |
| G5 | Regression | PASS; 1767 / 0 / 9 across 213 targets (P01 baseline 1759 / 0 / 9 across 212) |

## 5. Test totals

| Suite | Result |
|---|---|
| `cargo test -p wind-host --test p02_durable_execution --locked` | 4 passed, 0 failed |
| `cargo test -p wind-host --test p01_execution_lifecycle --locked` | 11 passed, 0 failed |
| `cargo test -p wind-host --test p01_mission_contract --locked` | 3 passed, 0 failed |
| `cargo test -p wind-adapters --test verification --locked` | 7 passed, 0 failed |
| `cargo test -p wind-runtime --lib --locked control::` | 7 passed, 0 failed |
| `cargo test -p wind-host --test wp03_goal_deliverable --locked` | 8 passed, 0 failed, 1 ignored |
| `cargo test -p wind-desktop-app --test p01_desktop_mission --locked` | 1 passed, 0 failed |
| `cargo test -p wind-desktop --test wp04_desktop_app --locked` | 6 passed, 0 failed |
| `cargo test --workspace --locked --no-fail-fast` | 1767 passed, 0 failed, 9 ignored |
| Timeouts | none |

The 9 ignored tests are the live-provider/network smokes that require
`OPENROUTER_API_KEY` (`BLOCKED_EXTERNAL`, out of P02 scope).

## 6. Artifact inventory (which executable executed each operation)

| Operation | Executable | Identity |
|---|---|---|
| Control plane, restart, worker claim, file tools, verifier | `wind-host.exe` | SHA-256 `EC270501…0354BC54`, pid + generation in host logs |
| In-process durable reopen (P02-R2) | test process + real SQLite runtime | `p02_durable_execution` target |
| Model boundary | scripted provider (`g04-fix-bug`) | no live provider call in P02 |
| Policy decision (P02-R3) | real policy engine, rule `deny.exec.verification` | `config/policy.toml` of the test workspace |

## 7. Reproduce

```powershell
rtk cargo check --workspace --locked
rtk cargo test -p wind-architecture-tests --locked
rtk cargo test -p wind-host --test p02_durable_execution --locked -- --nocapture
rtk cargo test -p wind-host --test p01_execution_lifecycle --locked
rtk cargo test -p wind-adapters --test verification --locked
rtk cargo test --workspace --locked --no-fail-fast
```

## 8. Defects

See `defects.md`. D1 (durable workspace), D2 (verifier denial propagation) and
D3 (recovery/terminal-commit surfacing) are the audit findings P02 owns; D4
(model request id collision after a same-second restart) was found by this
phase's run 1 and fixed before the accepted run 2. The failing run is preserved
at `logs/full-regression.run1-flake.*`.

## 9. Known limitations

- The terminal-commit failure path is proven by shutting down the storage
  writer in a unit test; there is no crash-injection point that fails only the
  terminal commit, so the retry-then-degrade path is not exercised end to end
  through `wind-host`.
- The verifier still needs a real verification command to reach `COMPLETED`;
  P02 only changes how a denial is *reported*. Approval-based verification
  (`WaitingApproval`) keeps its existing inconclusive behavior.
- `WORKSPACE_UNRESOLVED` rejects a root whose canonical identity changed
  (e.g. a junction retarget). That is intentional fail-closed behavior; a user
  flow to re-register a moved workspace belongs to a later phase.
- P02 does not add audit-store writes (that boundary is P03). The P02 audit
  obligation is met instead by two durable-enough channels: the
  `IntegrationRuntime::reconcile` path (`Some` and `None` alike) calls
  `RuntimeHealth::mark_degraded` and emits the structured event
  `event = "integrations.reconcile_operation_failed"` for every operation that
  cannot be reconciled, and the sticky `RuntimeHealth` keeps the host out of
  `READY` while durable state is unresolved. A durable audit store that
  survives a process restart belongs to P03 scope.

## 10. Decision

**P02 PASS. P03 is unlocked.** The source changes are uncommitted on top of
`a73845b`; committing them (and this evidence) is a separate, explicitly
requested step.

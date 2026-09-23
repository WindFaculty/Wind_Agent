# P01 handover — desktop mission contract

- **Phase**: P01 (plan `Plan_v1.md` §PHASE 01)
- **Run ID**: `20260923T153241Z-b23be48`
- **Source base SHA**: `df83f940be90b21c2802b9df7e49e3885aa353f8` (P00 audit baseline)
- **Candidate SHA**: `b23be487ca1a1b07e38111c4372a9e7fdcfa5b17` (P01 code + probe fix; `35404a5` is the P01 feature commit)
- **Candidate branch**: `integration/p00-baseline`
- **Candidate dirty state**: clean; only this evidence directory is untracked
- **Verdict**: `PASS` — unit, pipe integration and real desktop acceptance passed; the full regression is clean.

## 1. Problem

The audit (`artifacts/current-state-audit/20260923-1525/FINAL_REPORT.md`, F-01) proved that the
desktop's default mission was broken by a contract mismatch: `accept_mission` sent a bare goal to
`task_create`, which only records a `CREATED` task, and the fake control client returned an
`operation_id` the host had never accepted. Two contracts (`TaskCreate` with a hidden execution
trigger, `TaskExecute` as explicit execution) shared one method.

## 2. Production changes in P01

| Change | Path | Type |
|---|---|---|
| `mission_submit` control method (create + accept execution atomically) | `protocol/wind-protocol/src/control.rs`, `runtime/wind-runtime/src/control/handler.rs`, `runtime/wind-runtime/src/control/client.rs` | protocol/runtime |
| `task_create` is lifecycle only: `mode` + `workspace_root`, no `goal`/`verify`/`execute` | `protocol/wind-protocol/src/control.rs`, `runtime/wind-runtime/src/control/handler.rs` | protocol/runtime |
| Desktop mission API: `submit` → `MissionAccepted`, `create`/`execute` stay separate | `apps/desktop/src/mission.rs`, `plane.rs`, `shell.rs`, `testing.rs` | desktop |
| App core submits through `mission_submit`; acceptance carries session/task/operation/state | `apps/desktop-app/src/core.rs`, `ui/app.js` | desktop |
| CLI `control create` drops the `--goal` flag (it never executed anything) | `apps/cli/src/commands/control.rs` | cli |
| Generated control envelope schema | `schemas/control-envelope.schema.json` | generated |
| Probe fix: the onboarding dependency probe no longer spawns detected tools | `apps/desktop/src/onboarding.rs` | desktop |

`MissionAccepted` is `{ session_id, task_id, operation_id, state }` with `state = QUEUED` at
acceptance. Acceptance persists the task, turn and dispatchable queue row before returning; a
failure to accept is an explicit error, and a retried idempotency key returns the same operation.

## 3. Acceptance results

| ID | Attribute | Expected | Actual | Verdict | Evidence |
|---|---|---|---|---|---|
| P01-U1 | UNIT | `create != execute`: a lifecycle create opens no turn and accepts no work; executing an unknown task is rejected and creates nothing | `task_create` → `CREATED`, `turns = 0`; `task_execute` on `ses_p01_missing` → typed `NotFound`; task count unchanged | PASS | `logs/g4` / `outputs/g4-p01-mission-contract.log` |
| P01-U2 | UNIT | `mission_submit` creates the task and accepts its execution; a retried key returns the same operation | Acceptance `QUEUED`, task `ACTIVE`, durable execution belongs to the session; replay returned identical session + operation, one task total | PASS | same |
| P01-I1 | PROCESS | A bare goal over the real named pipe reaches the execution queue and a worker claims and runs it | `wind-host.exe` accepted `mission_submit` (no verify, no workspace override); `claim_generation >= 1`, terminal delivery, `bug.txt` modified by the real file tools | PASS | `outputs/g4-p01-mission-contract.log` |
| P01-R1 | REAL | The real desktop core submits a bare goal; observe the `operation_id` and the worker that claims it | `AppCore::accept_mission` returned `QUEUED` + operation; a worker claimed it (`claim_generation >= 1`); the operation reached a terminal delivery; the fixture file was fixed; the task carries a real turn | PASS | `outputs/g4-p01-desktop-mission.log` |
| P01-REG-FULL | PROCESS | Full workspace regression has a clean verdict | `cargo test --workspace --locked --no-fail-fast`: 212 targets, **1759 passed, 0 failed, 9 ignored**, exit 0 | PASS | `logs/full-regression.counts.txt`, `logs/full-regression.raw.log` |

## 4. Gate record (plan §Quy tắc nghiệm thu)

| Gate | Required evidence | P01 result |
|---|---|---|
| G1 | `cargo check --workspace --locked` | PASS (exit 0) | `logs/g1-workspace-check.log` |
| G2 | Architecture dependency tests | PASS; `cargo test -p wind-architecture-tests --locked` (16 tests, 9 suites) | `logs/g2-architecture-tests.log` |
| G3 | Unit / component | PASS; `wind-protocol` 10, `wind-desktop` 45, `wind-runtime` 38 library tests | `logs/g3-unit-component.log` |
| G4 | Real Windows acceptance | PASS; real `wind-host` over the named pipe and the real `AppCore` (Tauri command path) | `outputs/g4-*.log` |
| G5 | Regression | PASS; full sweep 1759 passed / 0 failed (baseline was 1713 / 41), no new failure | `logs/full-regression.counts.txt` |

## 5. Test totals

| Suite | Result |
|---|---|
| `cargo test -p wind-host --test p01_mission_contract --locked` | 3 passed, 0 failed |
| `cargo test -p wind-desktop-app --test p01_desktop_mission --locked` | 1 passed, 0 failed |
| `cargo test -p wind-host --test control_e2e --test wp03_goal_deliverable --locked` | 10 passed, 0 failed, 1 ignored |
| `cargo test -p wind-desktop-app --test p04_desktop_alpha --locked` | 5 passed, 0 failed, 1 ignored |
| `cargo test -p wind-desktop --test wp04_desktop_app --locked` | 6 passed, 0 failed |
| `cargo test --workspace --locked --no-fail-fast` | 1759 passed, 0 failed, 9 ignored |
| Timeouts | none |

The 9 ignored tests are the live-provider/network smokes that require `OPENROUTER_API_KEY`
(`BLOCKED_EXTERNAL`, out of P01 scope).

## 6. Artifact inventory (which executable executed each operation)

| Operation | Executable | Identity |
|---|---|---|
| Control plane, acceptance, worker claim, file tools | `wind-host.exe` | SHA-256 `61F7CBB9…09B147A`, pid + generation in host logs |
| Real desktop acceptance (`AppCore`, Tauri command path) | `wind-desktop-app.exe` (library under test) + `wind-host.exe` | SHA-256 `E1E2F5A9…4C9FE983` / `61F7CBB9…09B147A` |
| Model boundary | scripted provider (`g04-fix-bug` scenario) | no live provider call in P01 |

## 7. Reproduce

```powershell
rtk cargo check --workspace --locked
rtk cargo test -p wind-architecture-tests --locked
rtk cargo test -p wind-host --test p01_mission_contract --locked -- --nocapture
rtk cargo test -p wind-desktop-app --test p01_desktop_mission --locked -- --nocapture
rtk cargo test --workspace --locked --no-fail-fast
```

## 8. Defects

See `defects.md`. Two findings, both fixed before the candidate:
the fake control client invented an operation for a lifecycle create (D1), and the onboarding
dependency probe spawned detected tools with `--version`, which opened Edge and VS Code windows
because Edge treats the unknown flag as a launch (D2).

## 9. Known limitations

- P01 accepts that a bare goal reaches the coding loop. A no-verification mutation ends `FAILED`
  by design (G04-12) until the verifier/policy work of P02–P03; the P01 tests assert the loop ran
  (claimed worker, real patch, terminal delivery), not that verification passed.
- `mission_get` / `mission_cancel` remain target names; reads and cancellation use `task_get` /
  `execution_cancel` until a mission-specific projection is needed.
- Verification with a process command depends on the Windows sandbox; it is exercised by the
  broader suite, not by the P01 acceptance.

## 10. Decision

**P01 PASS. P02 is unlocked.** Candidate source `35404a5` (+ probe fix `b23be48`) is committed;
this evidence publication is a separate commit.

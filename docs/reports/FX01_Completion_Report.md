# FX01 completion report

- Date: 2026-09-21
- Baseline: `ed8f01f07102d49e8f99c20b63dec6104814cfb0`
- Scope: control acceptance, production host process path, worker ownership/recovery,
  verification terminality, and explicit session lifecycle.

## Executive verdict

FX01 is materially advanced but **not declared fully complete**. The production named-pipe
path now executes a scripted coding turn through the real `wind-host`, mutates a real
workspace, runs the real verifier, persists the result, survives a host restart, and never
reports a failed verification as a completed delivery. Durable acceptance and concurrent
idempotency/fencing have direct tests.

The remaining blocker is narrower and explicit: the suite does not yet force every required
crash window (especially effect-after-dispatch/before-result and verifier-before-terminal),
and ambiguous `RUNNING` work is deliberately parked in `NEEDS_RECONCILIATION` rather than
automatically resumed. That is fail-closed behavior, not proof of full crash recovery.

| Gate | Verdict | Evidence / remaining gap |
|---|---|---|
| `CONTRACT_CLEAR` | PASS | v2 exposes session and execution independently; acceptance is not delivery; legacy aliases are documented |
| `OFFLINE_PROCESS_E2E` | PASS | real `wind-host` process + named pipe + scripted model + filesystem mutation + verifier PASS/FAIL |
| `DURABLE_SUBMISSION` | PASS | turn, command receipt/idempotency, and `control_executions` row commit in one writer transaction |
| `CRASH_RECOVERY` | PARTIAL | queued recovery and terminal receipt after restart exist; ambiguous RUNNING is quarantined; forced critical-window matrix remains |
| `FX01` | PARTIAL / BLOCKED | cannot close until crash/effect/cancel race evidence is complete |

## Confirmed pre-change findings

1. The system test exercised `RuntimeControl` directly; the production process test covered
   only health/cancel and did not prove the verifier/coding path.
2. `task.execute` ran coding synchronously and wrote a best-effort JSON idempotency cache
   afterward, so the acceptance boundary was neither durable nor crash-atomic.
3. Control `TaskView.state` represented the session state under task-shaped names. A terminal
   turn intentionally left the session `ACTIVE`, but the contract made that relationship easy
   to misread.
4. Tool execution already had a durable attempt/effect ledger. Replacing it would duplicate
   authority; FX01 reuses its `UNKNOWN`/reconciliation semantics.
5. Verification was already wired into `CodingLoop`; the missing proof was that the production
   control/process path reached it and propagated its verdict correctly.

## Implemented architecture

### Atomic durable acceptance

Migration `0007_control_execution.sql` adds a durable control-execution queue and unique
`(scope, idempotency_key)` identity. `turn.submit` can carry a control execution payload.
The turn, user message, command receipt, canonical payload digest, and queue row are committed
by the same SQLite writer transaction. A replay with the same scope/key/payload receives the
same operation and turn; a mismatched payload is rejected by command idempotency.

The synchronous response is an acceptance receipt only:

```text
session_id + session_state=ACTIVE
turn_id + operation_id + execution_state=QUEUED
accepted=true
```

`execution.get` is the authoritative read path for progress and the terminal delivery.

### Worker ownership and fencing

A worker claims only `QUEUED` work with an atomic compare-and-swap. Claim increments
`claim_generation`; heartbeats and terminal writes require the same generation. A stale
generation cannot overwrite a newer result. An execution already `RUNNING` is never taken
over merely because its wall-clock lease expired: that cannot prove the old mutator stopped.

On host startup:

- `QUEUED` operations are safe to claim and start;
- `RUNNING` and `CANCEL_REQUESTED` become `NEEDS_RECONCILIATION`;
- terminal operations remain readable and are not rerun.

This makes split-brain writes fail closed. It does not yet provide automated reconciliation
for arbitrary external effects.

### Verification and terminality

The background worker invokes the accepted turn through `CodingLoop`, captures the workspace
patch and verifier report, and commits a terminal execution result with its generation fence.
Only a successful coding/verifier outcome becomes `COMPLETED`. A non-zero verifier outcome is
persisted as `FAILED` and is never projected as a completed delivery.

### Session lifecycle

Session lifecycle is independent of turn/execution lifecycle. A completed terminal turn leaves
the session `ACTIVE` so another turn can be submitted. Protocol v2 adds authoritative
`session_id`/`session_state` and explicit execution state. `task_id`/`state` remain temporary
v1 compatibility aliases; `domain_task_id`/`domain_task_state` are null when no domain task
exists. Explicit `task.complete` closes the session, after which another execute is rejected.

## Acceptance evidence

The Windows process E2E test performs all calls through a spawned, offline `wind-host` and its
real named pipe. It proves:

- control create/execute returns durable queued acceptance;
- a scripted model issues a valid filesystem tool call;
- the expected file is changed in the real temporary workspace;
- the real verifier passes before execution becomes `COMPLETED`;
- replaying the same idempotency key returns the same operation/turn and does not increment
  the claim generation or rerun the effect;
- a non-zero verifier produces `FAILED`, never a completed delivery;
- after killing and restarting the host, the same terminal durable receipt is readable;
- explicit session completion produces `COMPLETED`, and subsequent execution is rejected;
- a secret canary is absent from captured host stdout/stderr.

The concurrency test submits the same operation simultaneously, observes one durable identity
and one winning claim, rejects a terminal write with the wrong generation, then accepts the
correct fenced write.

## Commands and results

| Command | Result |
|---|---|
| `cargo check -p wind-runtime -p wind-protocol -p wind-host` | PASS |
| `cargo check --workspace --all-targets` | PASS |
| `cargo test -p wind-platform --test migrations` | PASS, 6/6 |
| `cargo test -p wind-runtime --test control_plane` | PASS, 9/9 |
| `cargo test -p wind-desktop --lib` | PASS, 45/45 |
| `cargo test -p wind-host --test wp03_goal_deliverable -- --test-threads=1` | PASS, 7/7 |
| process test `fx01_process_path_executes_and_recovers_verified_delivery` | PASS |
| `cargo test -p wind-protocol` | PASS, including committed schema drift |
| `WIND_LIVE_MODEL=nex-agi/nex-n2.5-mini:free cargo test -p wind-cli --test g03_live_smoke -- --ignored --nocapture --test-threads=1` | PASS, 1/1; one real request; durable usage/history; cost `0.0`; credential absent from CLI output |
| live production coding: `fx01_live_host_model_edits_workspace_and_passes_verifier` | PASS, 1/1 in 11.48s; real `wind-host`/named pipe/durable worker; live model invoked filesystem tool, changed `bug.txt`, verifier PASSED, execution COMPLETED; credential absent from host output |
| `cargo test --workspace --all-targets` | FAIL outside FX01: `wind-adapters/tests/p21_acceptance.rs` routes 4/24 planning cases to the wrong capability |
| scoped clippy with `-D warnings` | FX01 crates PASS after allowing five pre-existing lint findings outside changed lines |
| `cargo fmt --all -- --check` | FAIL on pre-existing workspace-wide formatting drift; all FX01 Rust files were formatted |

The strict clippy run first exposed existing findings in `wind-integration-vscode`, runtime
course code, and desktop onboarding/shell code. A second scoped run allowed exactly those five
named lints and completed successfully, so no additional warning was reported for this change.
The full workspace test failure is not hidden or reclassified as an FX01 pass; it is a separate
repository gate that should be repaired or baselined by the owner of the P21 routing planner.

## Fault matrix and honest limits

| Fault/race | Current behavior | Evidence | Verdict |
|---|---|---|---|
| duplicate concurrent acceptance | same durable operation/turn | automated test | PASS |
| stale terminal writer | generation CAS rejects write | automated test | PASS |
| verifier non-zero | execution FAILED, no delivery | real-process test | PASS |
| restart after terminal commit | durable receipt remains readable, no rerun | real-process test | PASS |
| host restart with QUEUED work | startup enumerates and starts queued rows | code path; no forced-window process test | PARTIAL |
| host restart with RUNNING work | quarantine as NEEDS_RECONCILIATION | code path; no forced-window process test | PARTIAL |
| crash before acceptance commit | SQLite transaction is atomic | storage design; no FX01 failpoint | PARTIAL |
| crash after commit before ACK | idempotency should return same receipt | transaction design; no forced process failpoint | PARTIAL |
| crash after tool effect before result | existing tool ledger records UNKNOWN | no FX01 real-process injection/reconciliation proof | BLOCKED |
| crash after verifier before terminal commit | rerun/reconcile policy not process-tested | no forced failpoint | BLOCKED |
| cancel-vs-complete / close-vs-submit | writer serialization and lifecycle validation apply | exhaustive race test absent | PARTIAL |

## Security and artifact hygiene

The new database row contains goal, workspace, verifier configuration, state, safe failure text,
and result JSON; it has no credential field. The process test injects a secret-shaped canary and
asserts it is absent from captured stdout/stderr. No API key is intentionally recorded in the
new receipt, artifact, or report. This is evidence for the tested path, not a claim that every
provider/logging path has been exhaustively audited.

## Remaining work required to close FX01

1. Add deterministic host failpoints and a child-process harness for: before acceptance commit,
   after commit/before ACK, after tool dispatch/effect/before durable result, after verification/
   before terminal commit, and during heartbeat/lease expiry.
2. Prove process-tree termination before any RUNNING recovery decision. Keep automatic replay
   disabled for `UNKNOWN` effects unless the specific tool declares and proves idempotency.
3. Implement and process-test reconciliation from tool-attempt evidence to either a known
   terminal result or a human-visible `NEEDS_RECONCILIATION` resolution.
4. Add cancel-vs-complete and close-vs-submit race tests and prove exactly one legal terminal
   transition wins.
5. Remove the v1 `task_id`/`state` aliases only in a future breaking protocol version after all
   consumers use the explicit session/domain-task/execution fields.

Until those items have evidence, the correct release statement is: production execution and
verification path proven; durable submission proven; comprehensive crash recovery not yet
proven; FX01 remains partially blocked.

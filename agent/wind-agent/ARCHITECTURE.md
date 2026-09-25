# wind-agent — Architecture

## Authority

| Decision | Owner | Notes |
|---|---|---|
| Turn state validity | `src/domain/turn_state.rs` (`TurnStateMachine`) | only place that decides which transition is legal |
| Transition intent from a response/failure | `src/execution/transition.rs` | maps response + error onto `TransitionIntent` |
| Turn creation/cancellation steps | `src/facade.rs`, `src/cancellation/durable.rs` | driven through the caller's `TurnTransaction` port |
| Turn execution sequence | `src/execution/execute_turn.rs` | one logical model request per step |
| Context/history assembly inputs | `src/execution/execution_context.rs` | reads durable transcript through ports |
| Model request persistence shape | `src/execution/model_step.rs` | TX1 REQUESTED, TX2 DISPATCHED, network outside TX |
| Result commit | `src/execution/response_commit.rs`, `src/execution/failure_commit.rs` | usage, transcript, tool calls, events |
| Completion classification | `src/completion/` | text / tool_calls / reasoning_only / empty / truncated / filtered |
| Coding loop + budgets | `src/execution/execution_loop.rs` | verification decides completion (G04-12) |
| P15 duplicate suppression / loop detection | `src/execution/duplicate_calls.rs`, `src/termination/loop_detector.rs` | identical read-only calls are not re-executed; identical steps are a loop |
| Tool state cho model (P19 cut-over) | `src/execution/working_set_tracker.rs` | P19.4 bỏ file tool-economy cũ; tool state đi qua working set và do `wind-context` render |
| Tool batch | `src/execution/tool_step.rs` | goes through `ports::ToolDispatch` only |
| Turn finalization | `src/termination/termination_policy.rs` | effective state + terminal event |
| Persistence atomicity | `ports::TurnRepository` (implemented by composition root) | `UPDATE ... WHERE state = ...` CAS |
| Process cancellation | `src/cancellation/` | live token registry + durable command path |
| Startup recovery | `src/recovery/reconciliation.rs` | interrupt non-terminal requests |
| Deterministic verification | `src/verification/` | criteria run through the tool port, persisted |
| Event transport | `ports::EventPublisher` | publish after commit only |

Model: the **agent decides validity**, the **adapter/repository guarantees
atomicity**:

```text
TurnStateMachine::transition(snapshot, intent)
        │ validates
        ▼
TransitionIntent ──► TurnRepository port ──► atomic persistence CAS
        │
        ▼
TransitionResult { previous, current, changed }
```

No repository may accept a transition the state machine refused; every terminal
event is emitted only when `changed == true`.

## Dependency direction

```text
domain/  ports/              (inner)
   ^
completion/ termination/ verification/ recovery/ cancellation/
   ^
execution/ -> facade.rs
```

- Files under `src/domain/` and `src/ports/` must not import outer capability
  modules; enforced by `tests/architecture/module_boundaries.rs`.
- The crate is forbidden to depend on provider adapters, model gateway/catalog
  implementations, `rusqlite`, `reqwest` or OS APIs. Verified by
  `tests/architecture/forbidden_imports.rs` and the per-crate policy in
  `apps/cli/src/deps.rs`.
- File-size policy: every production file is `<= 700 LOC`.

## Runtime invariants kept by this capability

| Invariant | Where |
|---|---|
| I08/I09: a terminal/cancelled turn is never resurrected to RUNNING | `TurnStateMachine` + repository CAS (`StartRunning`, `PhaseIfRunning`) |
| I15: empty / reasoning-only / truncated direct response is FAILED, never COMPLETED | `completion/classifier.rs`, `execution/response_commit.rs` |
| Exactly one terminal turn event | repository commits return `TransitionResult.changed == false` → empty pointers |
| Stale tool transition emits no second terminal event (P00.2) | `TransitionResult.changed` guard before any write |
| Cancelled request cannot complete (P00.3) | guarded `StartRunning`/`PhaseIfRunning`/`Finish` intents |
| G04-12: side-effecting coding task without verification is FAILED | `execution/execution_loop.rs` (`effects_observed`) |
| P15: a suppressed duplicate never hides an effect | `execution/tool_step.rs` (suppression only when `!effectful`, cache invalidated by every effectful call) |
| P15: a loop never completes a turn | `termination/loop_detector.rs` + `execution_loop.rs` (nudge once, then `FAILED` with a loop reason) |
| Usage durable even when the provider omitted it | `response_commit.rs` (NULL = UNKNOWN) |
| Crash points: AfterMutation / AfterModelRequest / AfterFirstModelToken / AfterProviderCompleted | caller-tx checkpoint + adapters in `infrastructure/adapters/wind-adapters/src/agent/` |

## Ports (composition-root responsibilities)

```text
model_port.rs        resolve/pricing/instance/stream (single model entry point)
context_port.rs      build the model-facing prompt + budget accounting
tool_port.rs         dispatch every tool call (incl. verification criteria)
turn_repository.rs   reads + atomic units of work + caller transactions
session_reader.rs    session state that gates turn execution
event_publisher.rs   publish committed event pointers
verifier_port.rs     deterministic verification verdict
```

## Decomposition note (P03 → P04)

P03 split the former god `service.rs` (1,612 LOC) out of the pre-P13
`wind-agent-runtime` crate. P04 moved the capability to `agent/wind-agent`
and replaced the concrete storage/gateway/catalog/context fields with the ports
above. P13 deleted the legacy crate: concrete adapters now live in
`infrastructure/adapters/wind-adapters/src/agent/`.

## Optimization note (P15)

P15 is the first phase allowed to change behavior. The optimized loop is still
the same state machine; only the amount of work per step changed:

```text
read-only call repeated, context unchanged
        → dispatch skipped, previous result reused (duplicate_calls++)

identical tool step repeated (or A/B/A/B cycle)
        → nudge once, then FAILED "loop detected"

usable completion, verification already ran, no effect since
        → reuse the verdict: a pass completes without a redundant check run,
          a repeated failure goes straight to the repair round

tool state changed since the model last saw it
        → land in the task-scoped working set; only the Context Pack in
          `wind-context` renders it back to the model
```

Every knob lives in `domain/loop_policy.rs` (`LoopPolicy`), so a future config
file or a test can disable one optimization without touching the loop. The
correctness gates are unchanged: tool-call budgets still count every proposed
call (suppressed included), verification still decides completion, and a loop
ends in `FAILED`, never in `COMPLETED`.

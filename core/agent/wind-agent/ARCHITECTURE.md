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
- The crate is forbidden to depend on `wind-storage`, `wind-model-gateway`,
  `wind-providers`, `wind-model-catalog`, `rusqlite`, `reqwest` or OS APIs.
  Verified by `tests/architecture/forbidden_imports.rs` and the per-crate
  policy in `apps/cli/src/deps.rs`.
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
| Usage durable even when the provider omitted it | `response_commit.rs` (NULL = UNKNOWN) |
| Crash points: AfterMutation / AfterModelRequest / AfterFirstModelToken / AfterProviderCompleted | caller-tx checkpoint + adapters in `wind-agent-runtime` |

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

P03 split the former god `service.rs` (1,612 LOC) inside
`crates/wind-agent-runtime`. P04 moved the capability to `core/agent/wind-agent`
and replaced the concrete `wind-storage`/gateway/catalog/context fields with
the ports above; the legacy crate now only holds adapters and the old API
signatures (P04 compatibility bridge).

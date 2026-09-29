# wind-agent

Agent capability (Core V2, P04): turn execution, the single turn state
authority, completion/termination semantics, cancellation registration,
deterministic verification and startup reconciliation.

The crate depends only on `wind-kernel` (primitives/state), the `wind-model`
and `wind-tooling` vocabularies, and its own ports. It never imports a database,
a provider, a model gateway, the context engine or an OS API — the adapters in
`wind-adapters` implement `src/ports/`. P13 dissolved the last compatibility
crates, so an agent change never opens a bridge crate.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Task/assignment contracts + DAG validation (WA04) | `src/tasks/` |
| Scheduler, lease fencing, worker occupancy (WA04) | `src/scheduler/` |
| Scheduler driver loop: reap / drain inbox / self-fence / dispatch (WA04) | `src/scheduler/driver.rs` |
| Parent-side join + verify (fan-out completion, WA04) | `src/join/` |
| Parent-child budget ledger (WA04) | `src/budget/` |
| Worker lifecycle registry + quarantine backstop (WA04) | `src/workers/mod.rs` |
| Turn / agent / run vocabulary (domain) | `src/domain/turn.rs`, `src/domain/agent.rs`, `src/domain/state.rs` |
| Turn budget vocabulary (domain) | `src/domain/budget.rs` |
| Execution loop (model -> tool -> model) | `src/execution/execution_loop.rs` |
| One model request (TX1/TX2 + model port) | `src/execution/model_step.rs` |
| Turn context / history / instructions | `src/execution/execution_context.rs` |
| Response commit (COMPLETED/VERIFYING/WAITING_TOOL) | `src/execution/response_commit.rs` |
| Failed/cancelled stream commit | `src/execution/failure_commit.rs` |
| Tool batch execution | `src/execution/tool_step.rs` |
| Valid-transition decisions (`TurnStateMachine`) | `src/domain/turn_state.rs` |
| Transition intent from a response/failure | `src/execution/transition.rs` |
| One turn entry point (`run_turn`, `run_turn_step`) | `src/execution/execute_turn.rs` |
| Empty / reasoning-only / truncated / filtered completion | `src/completion/` |
| Completion output shape (`CompletionOutput`) | `src/completion/completion_output.rs` |
| Recovery nudge note sau loop/failure | `src/completion/recovery_nudge.rs` |
| Duplicate read-only call suppression (P15.1) | `src/execution/duplicate_calls.rs` |
| Repeated-step / alternating-cycle loop detection (P15.2) | `src/termination/loop_detector.rs` |
| Early completion (cached deterministic verification, P15.3) | `src/execution/execution_loop.rs` (`try_complete`) |
| Deadline probe: bounded verification when the turn runs out of wall clock (G5.1) | `src/execution/execution_loop/deadline_probe.rs` (`probe_deadline`) |
| Verification plan shared by the completion path and the deadline probe | `src/execution/execution_loop.rs` (`completion_plan`) |
| Working-set tracking: files, hashes, failing verification (P19.4) | `src/execution/working_set_tracker.rs` |
| Durable working set load/save on resume (P19.3) | `src/execution/execution_loop.rs`, `src/ports/working_set_store.rs` |
| Dynamic agent phase / context level mix (P21.1) | `src/execution/execution_loop.rs` (`next_phase`) |
| Anti-hallucination mutation gate before dispatch (P21.2) | `src/ports/mutation_gate.rs`, `src/execution/tool_step.rs` |
| Closed-loop metrics (P21.4) | `src/execution/execution_loop.rs` (`CodingReport`) |
| P15 behavior policy (windows, thresholds, toggles) | `src/domain/loop_policy.rs` |
| Stops too early / too late (budget + finalize) | `src/termination/termination_policy.rs`, `src/termination/stop_condition.rs` |
| Wall-clock timeout | `src/termination/timeout.rs` |
| Verification criteria/request/result (pure vocabulary) | `src/domain/verification.rs` |
| Verification runner / plan execution | `src/verification/runner.rs`, `src/verification/plan.rs` |
| Targeted verification cho symbol/file cụ thể (P20) | `src/verification/targeted.rs` |
| Cancellation registry (in-process) | `src/cancellation/registry.rs` |
| Durable `turn.cancel` transaction | `src/cancellation/durable.rs` |
| Startup recovery / interrupted requests | `src/recovery/reconciliation.rs` |
| Recovery delegation sang worker khác (WA04) | `src/recovery/delegation.rs` |
| Turn creation inside a caller transaction | `src/facade.rs` |
| Model interaction (port) | `src/ports/model_port.rs` |
| Tool interaction (port) | `src/ports/tool_port.rs` |
| Persistence / atomic commit (port trait) | `src/ports/turn_repository/port.rs` |
| Context assembly (port trait) | `src/ports/context_port/mod.rs` |
| Context request task/phase/working set/evidence (P16.5/P19.3) | `src/ports/context_port/vocabulary.rs` |
| Durable working-set contract (port) | `src/ports/working_set_store.rs` |
| Anti-hallucination gate (port) | `src/ports/mutation_gate.rs` |
| Session state read (port) | `src/ports/session_reader.rs` |
| Event publication (port) | `src/ports/event_publisher.rs` |
| Verification transport (port) | `src/ports/verifier_port.rs` |
| Verification target vocabulary (port) | `src/ports/verification_targets.rs` |
| Public error taxonomy của crate | `src/error.rs` |
| Domain events phát ra sau commit | `src/events.rs` |
| Turn state machine + completion regression | `tests/turn_state_machine.rs`, `tests/completion.rs` |
| Parent-child budget ledger regression | `tests/budget_tests.rs` |

## Ownership

- The agent owns turn execution, completion semantics and the **turn state
  authority**: `TurnStateMachine::transition` decides what is legal.
- The repository port only guarantees the atomic compare-and-set; it never
  invents a transition.
- The agent never executes a tool itself; everything goes through
  `ports::ToolDispatch`.
- The agent never decides a task complete from model text; deterministic
  verification decides.
- P19: tool state reaches the model only through the Context Pack rendered by
  `wind-context`; the loop no longer appends a tool-economy digest. The
  working set is task-scoped, persisted per turn and revalidated on resume.
- P21: the loop owns the *dynamic phase* (`UNDERSTAND → IMPLEMENT → VERIFY →
  REPAIR`) and consults the `MutationGatePort` before dispatching a workspace
  mutation. A blocked mutation is a structured tool error, never a silent
  suppression: it does not set `effects_observed`, does not change state and
  still counts against the tool budget. `CodingReport` carries the P21.4
  metrics (`repairs`, `mutations`, `blocked_mutations`,
  `stale_evidence_blocks`, `verification_runs`, `verification_cache_hits`,
  `context_tokens`).
- Model text is untrusted: instructions and completion rules live here.

## Compatibility

P13 removed `wind-agent-runtime` (the P04 bridge). Concrete adapters live in
`infrastructure/adapters/wind-adapters/src/agent/`; callers import `wind_agent::*` directly.
See `ARCHITECTURE.md`.

## Chạy test

```text
cargo test -p wind-agent --locked          # state machine + purity + completion
cargo test -p wind-adapters                # agent adapters + verification
cargo test --workspace --all-features      # behavior is exercised from wind-runtime (G03/G04)
cargo test -p wind-architecture-tests      # dependency direction, file size, boundaries
```

Gate của crate này nằm ở `wind-architecture-tests`, không phải `wind-agent`:
`cargo test -p wind-architecture-tests --test module_boundaries`,
`--test forbidden_imports`, `--test file_size`, `--test ai_navigation`. Cùng một
lý do, mọi `[[test]]` của `wind-runtime` đều cần `--features system-gates`.

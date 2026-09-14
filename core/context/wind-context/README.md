# wind-context

Context capability (Core V2, P08): trusted instruction hierarchy, durable
history rendering, deterministic token budget and the canonical prompt builder.
Merges the former `wind-context-core` and `wind-instruction-runtime`, which were
always read together.

The agent only sees its own `ContextPort::build(...)` and never assembles
context details itself; instruction sources, budget accounting and truncation
policy live here. Scope is limited to G03 behavior — semantic compaction,
retrieval and memory are out of scope (no dummy interfaces).

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Canonical message list / system-vs-history rules | `src/context_builder.rs` |
| Truncation policy (reject vs drop oldest history) | `src/context_builder.rs` |
| Token estimate (bytes/4) and input budget math | `src/budget/token_budget.rs` |
| History message → model message rendering | `src/history/message.rs` |
| Instruction precedence scopes (product → workspace → session → task/turn) | `src/instruction/scope.rs` |
| Instruction ordering invariant + `source_ref` provenance | `src/instruction/set.rs` |
| Agent-facing port contract (`ContextPort`) | `core/agent/wind-agent/src/ports/context_port.rs` |
| Adapter mapping agent port → this engine | `adapters/wind-adapters/src/agent/context.rs` |
| History rows / turn messages storage | `core/agent/wind-agent/src/ports/turn_repository.rs` + `adapters/wind-adapters/src/persistence/agent/` |

## Ownership

- Instructions become exactly one `system` message; history and input can never
  be promoted to `system`.
- A narrower instruction scope can never follow a broader one (append order is
  validated, never silently sorted).
- An unknown context limit is rejected, never guessed.
- Only the oldest history messages may be dropped; the current input is never
  dropped or truncated.
- Empty history messages are dropped before dispatch (the model request
  contract rejects empty blocks).

## Compatibility

P13 removed the P08 bridges (`wind-context-core`, `wind-instruction-runtime`)
and `wind-agent-runtime`; callers import `wind_context::*` directly. The adapter
that maps the agent port lives in `adapters/wind-adapters/src/agent/context.rs`.

## Test

```text
cargo test -p wind-context                # unit (builder/instruction/budget) + integration
cargo test --workspace --all-features     # full behavior (G04 invariants)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

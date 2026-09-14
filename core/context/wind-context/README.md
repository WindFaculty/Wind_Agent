# wind-context

Context capability (Core V2, P08; evidence foundation P16): trusted
instruction hierarchy, durable history rendering, deterministic token budget,
the canonical prompt builder, and the P16 evidence/provenance vocabulary plus
the task-scoped working-set contract.
Merges the former `wind-context-core` and `wind-instruction-runtime`, which were
always read together.

The agent only sees its own `ContextPort::build(...)` and never assembles
context details itself; instruction sources, budget accounting, truncation
policy, evidence resolution and the working-set contract live here. Semantic
rendering of evidence into the model context (Context Pack) is P19 and
retrieval/indexing is P17 — no dummy interfaces are declared before then.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Canonical message list / system-vs-history rules | `src/context_builder.rs` |
| Truncation policy (reject vs drop oldest history) | `src/context_builder.rs` |
| Token estimate (bytes/4) and input budget math | `src/budget/token_budget.rs` |
| History message → model message rendering | `src/history/message.rs` |
| Semantic history units / atomic tool exchange (P16.3) | `src/history/unit.rs` |
| Evidence source precedence / authority L1 > L2 > L3 (P16.1) | `src/evidence/source.rs`, `src/evidence/authority.rs` |
| Provenance / content hash / freshness (P16.2) | `src/evidence/provenance.rs` |
| Evidence unit, conflict resolution, deterministic order (P16.1/P16.2) | `src/evidence/evidence.rs` |
| Working set contract (P16.4) | `src/working_set.rs` |
| Agent phase vocabulary (P16.5) | `src/agent_phase.rs` |
| Instruction precedence scopes (product → workspace → session → task/turn) | `src/instruction/scope.rs` |
| Instruction ordering invariant + `source_ref` provenance | `src/instruction/set.rs` |
| Agent-facing port contract (`ContextPort`) | `core/agent/wind-agent/src/ports/context_port.rs` |
| Adapter mapping agent port → this engine | `adapters/wind-adapters/src/agent/context.rs` |
| History rows / turn messages storage | `core/agent/wind-agent/src/ports/turn_repository.rs` + `adapters/wind-adapters/src/persistence/agent/` |
| P16 acceptance suite (7 invariants) | `tests/evidence_foundation.rs` |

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
- P16.1: evidence authority is fixed — runtime/verification > compiler/LSP >
  source/AST > static relation > architecture inference > LLM inference; for
  intelligence, `L1 > L2 > L3`. A weaker authority never overrides a stronger
  one; conflicts are reported, never silently merged.
- P16.2: code evidence must carry `workspace`, `path` and `content_hash`.
  Unknown provenance or a stale hash can never become authoritative context.
- P16.3: `ToolCall + ToolResult` is one atomic `ContextUnit`; a tool exchange
  is only constructible as a pair with matching ids, so compaction cannot split
  it.
- P16.4: a working set is task/session scoped and is not long-term memory; a
  foreign task's observations are rejected.

## Compatibility

P13 removed the P08 bridges (`wind-context-core`, `wind-instruction-runtime`)
and `wind-agent-runtime`; callers import `wind_context::*` directly. The adapter
that maps the agent port lives in `adapters/wind-adapters/src/agent/context.rs`.

P16 expanded the agent `ContextRequest` (task, agent state, working set,
evidence) and the builder request accordingly. The P15 tool-economy digest is
still rendered by the agent; P19 absorbs it into the working set / Context Pack.

## Test

```text
cargo test -p wind-context                           # unit + assembly + P16 evidence foundation
cargo test -p wind-context --test evidence_foundation # P16 exit gate (7 invariants)
cargo test --workspace --all-features                # full behavior (G04 invariants, P15 parity)
cargo test -p wind-architecture-tests                # dependency direction, file size, boundaries
```

# wind-context

Context capability (Core V2, P08; evidence foundation P16; planner P18):
trusted instruction hierarchy, durable history rendering, deterministic token
budget, the canonical prompt builder, the P16 evidence/provenance vocabulary
and the task-scoped working-set contract, and the P18 task analyzer, risk
model, L3 architecture intelligence and retrieval planner.
Merges the former `wind-context-core` and `wind-instruction-runtime`, which were
always read together.

The agent only sees its own `ContextPort::build(...)` and never assembles
context details itself; instruction sources, budget accounting, truncation
policy, evidence resolution, the working-set contract and the retrieval plan
live here. Semantic rendering of evidence into the model context (Context Pack)
is P19; indexing stays P17 — the planner consumes an adapter-mapped
`ArchitectureFacts` bundle and never touches the filesystem.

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
| Agent phase vocabulary (P16.5/P18.7) | `src/agent_phase.rs` |
| Task intent classification (P18.1) | `src/planner/intent.rs` |
| Task scope S0..S4 (P18.1) | `src/planner/scope.rs` |
| Risk dimensions and severity (P18.2) | `src/planner/risk.rs` |
| L3 architecture entities + deterministic routing (P18.4) | `src/planner/architecture.rs` |
| Task analyzer: intent + scope + risk + targets (P18.1) | `src/planner/task.rs` |
| Need scoring, phase mix, RetrievalPlan (P18.3/P18.7) | `src/planner/plan.rs` |
| LLM interpretation gate + claim reconciliation (P18.5/P18.6) | `src/planner/inference.rs` |
| Instruction precedence scopes (product → workspace → session → task/turn) | `src/instruction/scope.rs` |
| Instruction ordering invariant + `source_ref` provenance | `src/instruction/set.rs` |
| Agent-facing port contract (`ContextPort`) | `core/agent/wind-agent/src/ports/context_port.rs` |
| Adapter mapping agent port → this engine | `adapters/wind-adapters/src/agent/context.rs` |
| Adapter mapping index facts → planner `ArchitectureFacts` (P18.4) | `adapters/wind-adapters/src/intelligence/architecture.rs` |
| History rows / turn messages storage | `core/agent/wind-agent/src/ports/turn_repository.rs` + `adapters/wind-adapters/src/persistence/agent/` |
| P16 acceptance suite (7 invariants) | `tests/evidence_foundation.rs` |
| P18 acceptance suite (planner exit gate) | `tests/context_planner.rs` |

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
- P18.1: the task analyzer classifies intent, scope (S0..S4) and targets with a
  deterministic lexicon; the same task text and facts always yield the same
  analysis.
- P18.2: risk is a structured `RiskProfile` (blast radius, state mutation,
  persistence, external interface, concurrency, security, migration), never a
  free-form score. A high-risk mutation demands mandatory targeted L1
  verification.
- P18.3: the planner answers `RetrievalPlan { primary, supporting,
  verification, targets, depth, budget }`, never `level = L2`.
- P18.4: L3 is derived from deterministic facts (packages, module boundaries,
  routing rows, symbols, dependencies, imports, calls); routing is idf-weighted
  token scoring over that vocabulary. L3 is interpretation, `L1 > L2 > L3`.
- P18.5: an LLM architecture interpretation is rejected unless it cites
  evidence the runtime holds with complete provenance and a fresh hash.
- P18.6: an L3 claim contradicted by L1/L2 evidence is `Conflicted`; a claim
  whose hash moved is `Stale`. Neither is silently merged.
- P18.7: the phase mix is fixed: UNDERSTAND/PLAN → L3+L2, IMPLEMENT → L2+L1,
  VERIFY → L1+L2, failure expands L2, architectural surprise refreshes L3.

## Compatibility

P13 removed the P08 bridges (`wind-context-core`, `wind-instruction-runtime`)
and `wind-agent-runtime`; callers import `wind_context::*` directly. The adapter
that maps the agent port lives in `adapters/wind-adapters/src/agent/context.rs`.

P16 expanded the agent `ContextRequest` (task, agent state, working set,
evidence) and the builder request accordingly. P18 added `planner/` and the
adapter mapping; the agent loop still consumes the P15 tool-economy digest.
P19 absorbs that digest into the working set / Context Pack.

## Test

```text
cargo test -p wind-context                           # unit + assembly + P16 + P18 planner
cargo test -p wind-context --test evidence_foundation # P16 exit gate (7 invariants)
cargo test -p wind-context --test context_planner     # P18 planner exit gate
cargo test -p wind-adapters --test planner_routing    # P18 P14 8-case routing gate
cargo test --workspace --all-features                # full behavior (G04 invariants, P15 parity)
cargo test -p wind-architecture-tests                # dependency direction, file size, boundaries
```

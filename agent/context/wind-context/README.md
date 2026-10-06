# wind-context

Context capability (Core V2, P08; evidence foundation P16; planner P18;
context pack P19): trusted instruction hierarchy, durable history rendering,
deterministic token budget, the canonical prompt builder, the P16
evidence/provenance vocabulary and the task-scoped working-set contract, the
P18 task analyzer, risk model, L3 architecture intelligence and retrieval
planner, and the P19 Context Pack with its durable working-set snapshot.
Merges the former `wind-context-core` and `wind-instruction-runtime`, which were
always read together.

The agent only sees its own `ContextPort::build(...)` and never assembles
context details itself; instruction sources, budget accounting, truncation
policy, evidence resolution, the working-set contract, the retrieval plan and
the packed representation live here. Indexing stays P17 — the planner consumes
an adapter-mapped `ArchitectureFacts` bundle and never touches the filesystem.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Delegation task-graph proposals + compaction contract (WA04) — **không phải** `src/planner/` | `src/planning/mod.rs` |
| Canonical message list / system-vs-history rules | `src/context_builder.rs` |
| Truncation policy (reject vs drop oldest history) | `src/context_builder.rs` |
| Token estimate (bytes/4) and input budget math | `src/budget/token_budget.rs` |
| History message → model message rendering | `src/history/message.rs` |
| Semantic history units / atomic tool exchange (P16.3) | `src/history/unit.rs` |
| Evidence source precedence / authority L1 > L2 > L3 (P16.1) | `src/evidence/source.rs`, `src/evidence/authority.rs` |
| Provenance / content hash / freshness (P16.2) | `src/evidence/provenance.rs` |
| Evidence unit, conflict resolution, deterministic order (P16.1/P16.2) | `src/evidence/evidence.rs` |
| Working set contract (P16.4) | `src/working_set/mod.rs` |
| Đo duplicate-read proxy, refresh, freshness, churn và attribution UNKNOWN (P5) | `src/measurement/mod.rs`, `tests/p5_context_measurement.rs` |
| Incremental working-set delta / snapshot / restore / restart revalidation (P19.3) | `src/working_set/snapshot.rs` |
| Context Pack sections / rendering (P19.1) | `src/pack/mod.rs`, `src/pack/render.rs` |
| Section budget split / history cap (P19.2) | `src/pack/budget.rs` |
| Minimum sufficient context scoring / selection (P19.2) | `src/pack/candidate.rs` |
| Deterministic compaction order (P19.5) | `src/pack/compact.rs` |
| Pack construction from evidence/work-set/architecture (P19.1) | `src/pack/build.rs` |
| Agent phase vocabulary (P16.5/P18.7) | `src/agent_phase.rs` |
| — hết vùng `src/planner/`, xem phân biệt `planner/` vs `planning/` bên dưới — | — |
| Task intent classification (P18.1) | `src/planner/intent.rs` |
| Task scope S0..S4 (P18.1) | `src/planner/scope.rs` |
| Risk dimensions and severity (P18.2) | `src/planner/risk.rs` |
| L3 architecture entities + deterministic routing (P18.4) | `src/planner/architecture.rs` |
| Task analyzer: intent + scope + risk + targets (P18.1) | `src/planner/task.rs` |
| Need scoring, phase mix, RetrievalPlan (P18.3/P18.7) | `src/planner/plan.rs` |
| LLM interpretation gate + claim reconciliation (P18.5/P18.6) | `src/planner/inference.rs` |
| Instruction precedence scopes (product → workspace → session → task/turn) | `src/instruction/scope.rs` |
| Instruction ordering invariant + `source_ref` provenance | `src/instruction/set.rs` |
| Re-export surface của crate (một import duy nhất) | `src/lib.rs` |
| Agent-facing port contract (`ContextPort`) | `agent/wind-agent/src/ports/context_port/mod.rs` |
| Adapter mapping agent port → this engine | `infrastructure/adapters/wind-adapters/src/agent/context.rs` |
| Adapter mapping index facts → planner `ArchitectureFacts` (P18.4) | `infrastructure/adapters/wind-adapters/src/intelligence/architecture.rs` |
| Durable working-set store over SQLite (P19.3) | `infrastructure/adapters/wind-adapters/src/agent/working_set.rs` |
| History rows / turn messages storage | `agent/wind-agent/src/ports/turn_repository/port.rs` + `infrastructure/adapters/wind-adapters/src/persistence/agent/` |
| P16 acceptance suite (7 invariants) | `tests/evidence_foundation.rs` |
| P18 acceptance suite (planner exit gate) | `tests/context_planner.rs` |
| P19 acceptance suite (pack + durable working set) | `tests/context_pack.rs` |
| Canonical assembly + truncation regression | `tests/context_assembly.rs` |

### `src/planner/` khác `src/planning/` — hai thư mục, hai việc

Bảng trên có **hai** thư mục tên gần giống nhau, cùng cấp, không liên quan:

| Thư mục | Mố | Câu hỏi trả lời | Không thuộc về |
|---|---|---|---|
| `src/planner/` | P18 | "Với task text này, cần đọc file/symbol nào?" — intent, scope S0..S4, risk, L3 architecture, `RetrievalPlan` | không đề xuất task graph, không compaction |
| `src/planning/` | WA04.P4.T3/T4 | "Chia task graph thế nào và nén context thế nào?" — `ProposedTask`, delegation proposals, compaction contract | không phân tích task text, không chọn file để đọc |

`planner/` **đọc** task text và sinh ra *danh sách cần đọc*; `planning/` **nhận**
task graph đã được scheduler validate rồi định nghĩa cách nén nó. Sửa nhầm hai
chỗ này là hai lỗi khác nhau, không phải một.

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
- P19.1: the model receives one gathered Context Pack with a fixed section
  order (task, architecture, flow, primary, symbols, dependencies, changed
  state, failed verification, invariants, open questions, hypotheses, evidence)
  — never raw L1/L2/L3 dumps. The pack renders into the single system message
  after the instructions.
- P19.2: each section owns its share of the input budget
  (instructions/task/architecture/relations/source/working set/history/safety
  reserve); history can never consume the source share. Selection is
  deterministic: authority, task relevance, target relevance, freshness, risk,
  novelty, token cost.
- P19.3: the working set is snapshotted (files, hashes, symbols, failing
  verification, questions, hypotheses, effect revision) and restored on
  resume; captured hashes are revalidated and stale or missing entries are
  invalidated, never trusted. Hypotheses always render as
  `hypothesis=true confidence=... evidence=[...]`.
- P19.4: the legacy `ToolEconomy` digest is absorbed: tool execution produces
  structured observations in the working set, and only the pack renders them.
- P19.5: compaction is deterministic and ordered — deduplicate evidence,
  collapse repeated tool observations, compact resolved history, preserve
  active decisions, failing verification and current source evidence. No LLM
  summary participates.

## Compatibility

P13 removed the P08 bridges (`wind-context-core`, `wind-instruction-runtime`)
and `wind-agent-runtime`; callers import `wind_context::*` directly. The adapter
that maps the agent port lives in `infrastructure/adapters/wind-adapters/src/agent/context.rs`.

P16 expanded the agent `ContextRequest` (task, agent state, working set,
evidence) and the builder request accordingly. P18 added `planner/` and the
adapter mapping. P19 added `pack/`, the durable working-set snapshot and the
`ToolEconomy` cut-over; the agent loop passes its working set for the pack and
persists it per turn. P21 added the dynamic agent phase
(`ContextStepState.phase`) and closed the loop: the adapter planner
(`infrastructure/adapters/wind-adapters/src/agent/planner.rs`) now feeds the plan, the L3
model and the resolved L1/L2 evidence into `build_pack`, caches the planning
view per index generation and implements the agent `MutationGatePort`.

## Chạy test

```text
cargo test -p wind-context --locked                     # unit + assembly + P16 + P18 + P19
cargo test -p wind-context --test evidence_foundation # P16 exit gate (7 invariants)
cargo test -p wind-context --test context_planner     # P18 planner exit gate
cargo test -p wind-context --test context_pack        # P19 pack + working-set gate
cargo test -p wind-adapters --test planner_routing    # P18 P14 8-case routing gate
cargo test -p wind-adapters --test working_set_store  # P19 durable working set
cargo test -p wind-adapters --test p21_closed_loop    # P21 planner -> pack closed loop
cargo test -p wind-adapters --test p21_acceptance     # P21 24-task internal acceptance
cargo test -p wind-adapters --test p21_mutation_gate  # P21 anti-hallucination gate
cargo test -p wind-runtime --test p19_context_pack    # P19 runtime restart reload
cargo test -p wind-runtime --test p21_closed_loop     # P21 gate end to end
cargo test --workspace --all-features                 # full behavior (G04 invariants, P15 parity)
cargo test -p wind-architecture-tests                 # dependency direction, file size, boundaries
```

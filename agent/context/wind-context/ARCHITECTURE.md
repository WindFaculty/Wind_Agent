# wind-context — architecture

## Authority

Capability owner: `agent` → `wind-context` (crate thứ ba của
`agent/CAPABILITY.toml`). Crate này **không** sở hữu bảng hay state machine
nào: nó chỉ quyết định *cái gì được phép đi vào model*.

| Decision | Owner |
|---|---|
| May an instruction be added in this order? | `instruction::InstructionSet::push` |
| How is the system prompt rendered? | `instruction::InstructionSet::system_prompt` |
| Does the context fit the verified budget? | `context_builder::build_context` (`budget::ContextLimits`) |
| What is dropped when over budget? | `context_builder::TruncationStrategy` |
| Is an empty/unknown case rejected? | `context_builder::ContextError` |
| How are history messages rendered? | `history::HistoryMessage` |
| How are history messages grouped into semantic units? | `history::units_from_history` (P16.3) |
| Can a tool call and its result be separated? | No — `history::ToolExchange::pair` (P16.3) |
| Which evidence source outranks which? | `evidence::EvidenceSource::rank` / `evidence::Authority` (P16.1) |
| Is a piece of evidence authoritative? | `evidence::Evidence::is_authoritative` (P16.2) |
| Who wins an evidence conflict? | `evidence::EvidenceSet::resolutions` (P16.1/P18.6) |
| May an observation join a working set? | `working_set::WorkingSet::apply_observation` (P16.4) |
| What intent does a task have? | `planner::intent::classify_intent` (P18.1) |
| How far does a task reach? | `planner::scope::classify_scope` (P18.1) |
| How risky is a task and why? | `planner::risk::derive_risk` (P18.2) |
| Which capability owns a task? | `planner::architecture::ArchitectureModel::route` (P18.4) |
| Which targets are retrieved? | `planner::task::analyze` (P18.1/P18.3) |
| What level mix does the plan request? | `planner::plan::build_plan` (P18.3/P18.7) |
| When is an LLM architecture claim accepted? | `planner::inference::validate_inference` (P18.5) |
| Is an architecture claim conflicted or stale? | `planner::inference::reconcile_claim` (P18.6) |
| What does the model actually see? | `pack::build_pack` + `pack::render_pack` (P19.1) |
| How much of each section fits? | `pack::PackBudget` (P19.2) |
| Which candidate evidence is packed? | `pack::candidate::select_candidates` (P19.2) |
| In what order is duplicate context collapsed? | `pack::compact` (P19.5) |
| Can a tool call and its result be split by compaction? | No — `pack::compact_units` (P19.5) |
| How is the working set restored after a restart? | `working_set::WorkingSet::restore` / `revalidate` (P19.3) |
| What history/turn rows exist? | agent `TurnRepository` port + persistence adapter |
| When is the context rebuilt for the next model step? | `agent/wind-agent/src/execution/execution_context.rs` (through `ContextPort`) |

## Invariants

1. **Exactly one system message** — instructions render once; untrusted
   history/input content can never become a `system` block.
2. **Deterministic precedence** — scopes are appended in non-decreasing rank;
   a late broader instruction is an error, never a silent reorder.
3. **No guessing** — `None` context limit produces `UnknownContextLimit`; the
   builder never invents a default window.
4. **Input is never sacrificed** — truncation only removes oldest history; if
   the fixed part still exceeds the budget the build fails.
5. **Provenance is preserved** — `InstructionSource.source_ref` travels with
   the rendered instruction for audit.
6. **No infrastructure** — no storage, HTTP, OS or agent types cross this crate
   boundary (policy-checked). The agent-facing `ContextPort` stays in
   `agent`; the adapter owns the mapping.
7. **Fixed authority (P16.1)** — runtime/verification > compiler/LSP >
   source/AST > static relation > architecture inference > LLM inference;
   `L1 > L2 > L3`. `Authority` is derived from `EvidenceSource`, never caller
   chosen. Conflicts resolve to the strongest unit deterministically; the
   overridden unit is reported, never merged.
8. **Provenance is mandatory (P16.2)** — authoritative code evidence needs
   `workspace`, `path` and `content_hash`; a unit with unknown provenance or a
   stale hash may exist but never enters the authoritative set.
9. **Tool exchange atomicity (P16.3)** — `ToolExchange` is private-field paired
   (call + result, matching ids); `drop_oldest_units` removes whole units, so
   compaction cannot split a call from its result.
10. **Task scope (P16.4)** — a `WorkingSet` belongs to exactly one `TaskScope`;
    a foreign task's observations are rejected, and `build_context` rejects a
    working set that does not match the request task.
11. **Deterministic ordering (P16.1)** — `EvidenceSet::ordered`,
    `EvidenceSet::authoritative` and `EvidenceSet::resolutions` are functions
    of the evidence, not of insertion order.
12. **Deterministic planning (P18)** — the same `ArchitectureFacts` and task
    text produce the same analysis, targets, routing order and plan. Routing
    tokens are scored by fixed weights (package 8 > responsibility 4 > symbol 2
    > path 1) and idf over capabilities; ties break by area, so insertion order
    never matters.
13. **L3 never overrides L1/L2 (P18.4/P18.6)** — architecture interpretation is
    derived from deterministic facts and stays `Authority::L3`. A claim
    contradicted by source/relation evidence is `Conflicted`; a claim whose
    content hash moved is `Stale`.
14. **No evidence, no interpretation (P18.5)** — an LLM architecture
    hypothesis without cited, fresh, complete-provenance evidence is rejected
    before it can enter the model.
15. **Risk forces verification (P18.2)** — a `RiskProfile` of high severity
    produces mandatory L1 verification targets; low-risk documentation changes
    do not.
16. **Phase mix is fixed (P18.7)** — UNDERSTAND/PLAN → L3+L2, IMPLEMENT →
    L2+L1, VERIFY → L1+L2; failure expands L2, architectural surprise refreshes
    L3. The planner decides the mix; the agent never sees raw L1/L2/L3.
17. **The pack is gathered, never a dump (P19.1)** — the model receives the
    fixed Context Pack sections rendered deterministically; only authoritative
    evidence (fresh hash, complete provenance, conflict winner) can enter, so
    stale evidence never reaches the model.
18. **Section budgets are owned (P19.2)** — each section spends its own share;
    history is fixed outside the pack and can never consume the source share.
    Mandatory lines (current changes, failing verification, open questions,
    hypotheses) survive a full section.
19. **Durability is task-scoped and revalidated (P19.3)** — the working-set
    snapshot is keyed by the task; on restore every captured hash is checked
    and a moved or missing file is invalidated. Hypotheses persist with
    confidence and evidence references, never as facts.
20. **Compaction is deterministic (P19.5)** — dedupe evidence, collapse
    repeated observations, compact resolved history, preserve active
    decisions, failing verification and current source evidence; a tool
    exchange stays one atomic unit. No LLM summary is in the path.

## Dependency position

```text
agent/context/wind-context
        │ depends on
        ▼
wind-model (dto: ChatMessage/ChatRole/ContentBlock)
+ serde_json (tool-call arguments in semantic units)
+ thiserror

bridge:    wind-context-core ──re-export──► wind-context (removed P13)
bridge:    wind-instruction-runtime ──re-export──► wind-context (removed P13)
adapter:   wind-adapters/src/agent/context.rs ──implements──► agent ContextPort
adapter:   wind-adapters/src/agent/planner.rs ──implements──► agent MutationGatePort
           (plans + L1/L2 evidence + L2 impact over the P17 snapshot)
adapter:   wind-adapters/src/intelligence/architecture.rs ──maps index facts──►
           wind_context::planner::ArchitectureFacts
```

The planner never depends on `wind-code-intelligence`: the adapter maps the
P17 snapshot into planner-owned facts, so Context stays the only capability
that decides what enters the model.

## Deferred to later phases

## Measurement V2 (P5)

`src/measurement/mod.rs` chỉ đọc WorkingSet/EvidenceSet/ContextPack. Adapter
`wind-adapters/src/agent/context_measurement.rs` gắn tap vào ContextCorePort;
chưa có A/B campaign. Duplicate read là proxy từ observation
không mutating có path, vì observation chưa mang loại operation/hash/thời gian.
Refresh sau mutation đo coverage, chưa đo lag theo milliseconds. Mẫu số rỗng
hoặc attribution thiếu được giữ UNKNOWN; useful-context ratio không suy từ
việc một entry xuất hiện trong pack. Churn không ghép working set khác task.
Không dùng các metric này để tự thay đổi retrieval/compaction hoặc routing.

- `ports/` for memory retrieval stays out until the memory phase; no dummy
  interfaces are declared.

P20 (symbol/query tools, batch reads, targeted verification, Python language
pack) and P21 (closed-loop wiring, anti-hallucination gate, internal
acceptance) are implemented. P21.5 (external benchmark campaign) has **NOT_RUN**:
spec gốc đã bị xoá cùng thư mục `docs/development`; phần còn lại là harness
`tests/acceptance/p21_campaign_spec_test.ps1` và các gate
`infrastructure/adapters/wind-adapters/tests/p21_acceptance.rs`.

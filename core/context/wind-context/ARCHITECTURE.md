# wind-context — architecture

## Authority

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
| What history/turn rows exist? | agent `TurnRepository` port + persistence adapter |
| When is the context rebuilt for the next model step? | agent `execution/execution_context.rs` (through `ContextPort`) |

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
   `core/agent`; the adapter owns the mapping.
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

## Dependency position

```text
core/context/wind-context
        │ depends on
        ▼
wind-model (dto: ChatMessage/ChatRole/ContentBlock)
+ serde_json (tool-call arguments in semantic units)
+ thiserror

bridge:    wind-context-core ──re-export──► wind-context (removed P13)
bridge:    wind-instruction-runtime ──re-export──► wind-context (removed P13)
adapter:   wind-adapters/src/agent/context.rs ──implements──► agent ContextPort
```

## Deferred to later phases

- L1/L2 index and relation graph (P17) — the evidence vocabulary here is what
  the index will emit; no parser or storage lives in this crate.
- Task analyzer, scope/risk model and the Context Planner (P18) — the
  `AgentPhase` vocabulary is already requested, but the need scoring and level
  mix planning arrive in P18.
- Deterministic compaction, Context Pack rendering, durable working-set
  persistence and the ToolEconomy cut-over (P19).
- `ports/` for memory retrieval stays out until the memory phase; no dummy
  interfaces are declared.

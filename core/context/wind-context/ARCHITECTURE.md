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

## Dependency position

```text
core/context/wind-context
        │ depends on
        ▼
wind-contracts (dto: ChatMessage/ChatRole/ContentBlock)
+ thiserror

bridge:    wind-context-core ──re-export──► wind-context (removed P13)
bridge:    wind-instruction-runtime ──re-export──► wind-context (removed P13)
adapter:   wind-agent-runtime/src/adapters/context.rs ──implements──► agent ContextPort
```

## Deferred to later phases

- `ports/` (`memory_reader`, `instruction_source`) and `provenance/` as a
  first-class module belong to the memory/retrieval phases; no dummy
  interfaces are declared while only runtime-owned instructions exist.
- Semantic compaction/history selection stays out of scope (P08 plan; G06).

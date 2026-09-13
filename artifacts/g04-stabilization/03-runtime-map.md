# 03 — Runtime map (G00–G04)

Coding-turn execution path with the seams inspected and the invariants enforced there.

```
apps/cli/src/commands/chat.rs                   task prompt + trusted coding instruction
  └─ crates/wind-app/src/tooling.rs             composition root: CodingLoop::with_instruction(coding_instruction)
       ├─ crates/wind-agent-runtime
       │    ├─ coding.rs                        coding loop: instruction, iteration budget, unusable-output nudge
       │    ├─ service.rs                       turn orchestration, completion validation, terminal guards, events
       │    ├─ verification.rs                  deterministic verification + actionable failure evidence
       │    └─ types.rs                         CompletionOutput classification; DEFAULT_CODING_INSTRUCTION
       ├─ crates/wind-session-runtime           session/turn state
       ├─ crates/wind-model-gateway
       │    ├─ service.rs                       attempts, retries, fallback rules, commitment, single terminal error
       │    └─ assembler.rs                     stream canonicalization; fragmented tool args validated on completion
       ├─ crates/wind-providers
       │    ├─ openrouter.rs                    SSE adapter: content/reasoning variants, activity-gated timeouts
       │    └─ scripted.rs                      deterministic scenarios for regression tests
       ├─ crates/wind-tool-runtime/src/pipeline.rs
       │                                        normalize → validate → dispatch; guarded operation transitions
       ├─ crates/wind-workspace                  resolved workspace authority (tests/path_authority.rs)
       ├─ crates/wind-storage/src/repository.rs  durable state; start_running_if_nonterminal
       └─ crates/wind-event-runtime              canonical events persisted with state
```

## Seam invariants

| Seam | Rule | Reference |
|---|---|---|
| Provider adapter | provider DTOs never leak past the adapter; `reasoning` / `reasoning_content` / `reasoning_details` canonicalized once | `openrouter.rs` |
| Provider adapter | any delta (text, reasoning, tool fragment) counts as stream activity; no false first-token timeout | `openrouter.rs` `saw_activity` |
| Model gateway | no retry/fallback stitching after commitment; exactly one terminal `Error` | `wind-model-gateway/src/service.rs` |
| Agent runtime | `turn.completed` only with usable output; coding turn COMPLETED only after verification PASS | `service.rs`, `coding.rs`, `types.rs` |
| Agent runtime | a terminal turn is never resurrected by a stale RUNNING write | `repository.rs` `start_running_if_nonterminal` |
| Tool runtime | invalid calls never dispatched; terminal events only when the durable row actually transitioned | `pipeline.rs` |
| Verification | failure feedback carries command + bounded stdout/stderr tail | `verification.rs` |

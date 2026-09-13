# 06 — Fix plan

Order followed: P0 correctness → P1 reliability/quality → P2 coverage. Each fix: reproduction test (or scripted scenario) → code change → regression test → measurement.

| Bug | Fix | Reproduction | Test |
|---|---|---|---|
| B01 | reasoning field fallback chain + activity-gated timeouts (`openrouter.rs`) | unit payloads per shape | 3 unit tests |
| B02 | `CompletionOutput` classifier + nudge/truncated handling (`types.rs`, `service.rs`, `coding.rs`) | `g04-empty-completion`, `g04-empty-then-fix`, `g04-length-then-fix` | 3 app tests |
| B03 | `start_running_if_nonterminal` guard (`repository.rs`, `service.rs`) | cancel-then-resume scenario | `terminal_turn_cannot_be_resurrected` |
| B04 | checked tool-op transitions; refuse stale terminal events (`pipeline.rs`) | concurrent deny/finish/recovery paths | existing suite (race not unit-tested) |
| B05 | single terminal Error; commitment-aware emission (`wind-model-gateway/src/service.rs`) | post-commitment failure | `gateway_pipeline.rs` exact-count assertion |
| B06 | command + stdout/stderr tails in verification detail (`verification.rs`) | failing verify command | `verification_failure_feedback_includes_command_output` |
| B07 | trusted coding instruction channel (`types.rs`, `tooling.rs`, `apps/cli`, `agents.toml`) | A-BUG-02 timeout/loop | benchmark measurement |
| B08 | scenario + regression coverage (scripted 21→25 IDs; new test file) | — | 390 tests total |

## Explicitly out of scope

- G05 features (none implemented).
- Benchmark-specific tuning / hardcoding (checked: no fixture IDs in `crates/` or `apps/`).
- Context/tool-output compaction (P2) beyond the instruction fix — no high-confidence, measured opportunity was left that fit the remaining budget.

## Benchmark protocol kept constant

Same fixtures, same starting workspace, same wall cap (900 s), same hidden graders, same protected-file checks, same Wind binary for all after-phase runs. Model/endpoint per arm is documented in 00/09.

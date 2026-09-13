# 08 — Regression results

## Full suite (final, on the frozen tree)

```
cargo fmt --all -- --check                                        → PASS (FMT_EXIT=0)
cargo clippy --workspace --all-targets --all-features -- -D warnings → PASS (0 warnings)   [clippy-final.txt]
cargo test --workspace --all-features                              → PASS
                                                                    390 passed / 0 failed / 1 ignored   [08-final-test-output.txt]
```

- 83 test binaries; the single ignored test is the pre-existing opt-in `g03_live_openrouter_smoke`.
- Live provider regression (§49): `cargo test --test g03_live_smoke -- --ignored` → **PASS** in `apps/cli` (4.26 s). Real OpenRouter call recorded 2 messages and usage `input=63 output=5 cost=$0.00001245 (cost_source=openrouter-usage)`. `LIVE_PROVIDER_TEST = PASS`.

## Progression

| Checkpoint | Passed | Failed | Ignored |
|---|---:|---:|---:|
| Baseline | 379 | 0 | 1 |
| Fix round 1 | 379 | 0 | 1 |
| Fix round 2 (frozen for benchmark) | 390 | 0 | 1 |
| Final (post-benchmark) | 390 | 0 | 1 |

## Targeted regression tests added

| Invariant | Test |
|---|---|
| I15 empty completion | `empty_completion_never_silently_completes` |
| I15 recovery | `empty_completion_is_recovered_by_a_nudge` |
| I15 truncation | `truncated_completion_is_not_treated_as_final_answer` |
| I06 invalid tool call | `invalid_tool_call_is_never_dispatched` (+ scripted `g04-invalid-args`) |
| I10 completion after verification | `coding_turn_emits_turn_completed_once_after_verification` |
| Verification feedback | `verification_failure_feedback_includes_command_output` |
| I08/I09 terminal immutability | `terminal_turn_cannot_be_resurrected` |
| I16 reasoning variants | 3 provider unit tests |
| I03 commitment | gateway `failure_after_commitment_...` asserts exactly one Error |
| I13 fragmentation | pre-existing `fragmented_tool_arguments_are_validated_on_completion` |

## Benchmark-safety checks

- No fixture/task identifier appears in `crates/` or `apps/` (no benchmark hardcode).
- No credential material in `artifacts/g04-stabilization/` or captured agent output (scan clean).
- Harness re-runs are deterministic per fixture (git baseline per workspace, hidden graders copied post-episode).

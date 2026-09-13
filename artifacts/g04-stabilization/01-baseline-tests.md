# 01 — Baseline tests

Repo-standard commands:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

| Checkpoint | Passed | Failed | Ignored | Evidence |
|---|---:|---:|---:|---|
| Baseline (pre-fix) | 379 | 0 | 1 | `01-baseline-test-output.txt` |
| Fix round 1 | 379 | 0 | 1 | `fix1-test-output.txt` |
| Fix round 2 (frozen for benchmark) | 390 | 0 | 1 | `fix2-test-output.txt` |
| Final (post-benchmark, same tree) | 390 | 0 | 1 | `08-final-test-output.txt` |

- `cargo fmt --all -- --check` → PASS (`FMT_EXIT=0`, re-checked 2026-09-13)
- `cargo clippy --workspace --all-targets --all-features -- -D warnings` → PASS, 0 warnings (`clippy-final.txt`)
- Ignored (pre-existing, opt-in): `g03_live_openrouter_smoke` — live provider smoke requiring a real key. It was executed manually for §49: **PASS** (4.26 s; usage recorded, `cost_source=openrouter-usage`).

## Test growth: 379 → 390 (+11)

- `crates/wind-app/tests/g04_stabilization.rs` (new, 7 tests):
  - `empty_completion_never_silently_completes`
  - `empty_completion_is_recovered_by_a_nudge`
  - `truncated_completion_is_not_treated_as_final_answer`
  - `invalid_tool_call_is_never_dispatched`
  - `coding_turn_emits_turn_completed_once_after_verification`
  - `verification_failure_feedback_includes_command_output`
  - `terminal_turn_cannot_be_resurrected`
- `crates/wind-providers/src/openrouter.rs` unit tests (4 new): reasoning aliases / de-duplication / fallback shape / empty-completion activity.
- 4 new scripted provider scenarios in `crates/wind-providers/src/scripted.rs`: `g04-empty-completion`, `g04-empty-then-fix`, `g04-length-then-fix`, `g04-invalid-args` (ID list 21 → 25).
- `crates/wind-model-gateway/tests/gateway_pipeline.rs`: post-commitment failure now asserts **exactly one** terminal `Error` event.

## Important production tests already present and green

`e2e_05_failed_verification_never_completes` (wind-app E2E), gateway pipeline commitment tests, provider scripted matrix, storage migrations, durable runtime, workspace `path_authority`, tool pipeline state-machine tests.

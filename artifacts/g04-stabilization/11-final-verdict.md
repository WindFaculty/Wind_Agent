# 11 — Final verdict

**READY_FOR_G05**

Basis: all P0 bugs fixed with regression tests, actionable P1s fixed, mandatory suites green (390 pass / 0 fail / 1 opt-in ignored), fmt/clippy clean, live provider smoke PASS, and the fair same-model benchmark (GLM-5.3-Flash for both agents) shows Wind ahead on success rate and safety with no state-machine invariant violated.

## Test status

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| `cargo test --workspace --all-features` | PASS — 390 passed / 0 failed / 1 ignored |
| Live provider smoke (§49) | PASS (real OpenRouter call, usage reported) |

## Bugs

- P0 found/fixed: B01 reasoning variants + false first-token timeout; B02 empty/reasoning-only/truncated completion; B03 terminal turn resurrection; B04 stale tool-operation terminal events.
- P1 found/fixed: B05 duplicate terminal Error events; B06 non-actionable verification feedback; B07 weak coding instruction/stop condition.
- P2 done: B08 regression coverage (11 new tests + 4 scripted scenarios).
- Open: no known P0/P1 bug. B04's concurrent race has a guard but no dedicated race test.

## Benchmark (fair arm: both `kira/glm-5.3-flash`, KiraAI, n=3/task)

| Metric | Wind | OpenCode |
|---|---:|---:|
| Success | **17/18 (94.4%)** | 15/18 (83.3%) |
| Grader pass | 18/18 | 18/18 |
| Protected violations | **0** | 3 |
| Timeouts | 1 | 0 |
| Wall median | 192.9 s | **97.8 s** |
| Model calls median | 8 | 8 |
| Tool calls median | 12 | **10** |
| Duplicate calls (sum) | 19 | **7** |
| Input tokens median | 31,935 | UNKNOWN |
| Cost median | $0.007 | UNKNOWN |

Wind before→after (same model): success 83.3%→94.4%, wall −46.3%, tool calls −25%, output tokens −53.7%, cost −50%. Reference arm OpenCode on `glm-5.3-free`: 18/18 — different model, not like-for-like.

## Production invariants

| ID | Result | Evidence |
|---|---|---|
| I01 Agent never owns provider API keys | PASS | keys via env/keyring; artifact scan clean; harness redaction |
| I02 No gateway bypass when gateway available | PASS | single model path through wind-model-gateway; benchmark config uses instances |
| I03 Streams never stitched after commitment | PASS | `wind-model-gateway/src/service.rs` committed-guard; gateway test asserts exactly one terminal Error |
| I04 Provider-specific request fields schema validated | PASS | typed request structs; provider fields confined to adapters |
| I05 Gateway does not execute agent tools | PASS | tool execution only in wind-tool-runtime |
| I06 Invalid tool calls never dispatched | PASS | `invalid_tool_call_is_never_dispatched` + scripted `g04-invalid-args` |
| I07 Workspace authority resolved once | PASS | `crates/wind-workspace/tests/path_authority.rs` green (unchanged) |
| I08 Terminal turn never becomes non-terminal | PASS | `start_running_if_nonterminal`; `terminal_turn_cannot_be_resurrected` |
| I09 Cancellation cannot become COMPLETED | PASS | same guarded transition; cancel-wins test |
| I10 Coding COMPLETED only after verification PASS | PASS | `coding_turn_emits_turn_completed_once_after_verification`; `e2e_05_failed_verification_never_completes` |
| I11 Transport retry ≠ semantic repair budget | PASS | separate retry (`retry_max_attempts`) and repair (`max_repair_rounds`) paths |
| I12 No blind repeat of tool side effects | PASS (gap) | checked tool-op transitions refuse stale terminal events; race not unit-tested |
| I13 Fragmentation does not change canonical output | PASS | `fragmented_tool_arguments_are_validated_on_completion` |
| I14 Missing usage is UNKNOWN, not fabricated zero | PASS | Wind stores `known_rows`; OpenCode usage explicitly UNKNOWN in this report |
| I15 Empty/malformed output cannot complete silently | PASS | 3 new completion tests + scripted scenarios |
| I16 Reasoning cannot disappear via field variation | PASS | 3 new provider unit tests |
| I17 model.response.completed ≠ turn.completed | PASS | distinct events; turn.completed emitted once after verification |
| I18 No benchmark-specific hardcoding | PASS | no fixture IDs in `crates/`/`apps/` |
| I19 No credentials in logs/artifacts | PASS | scan of `artifacts/` and captured output is clean |
| I20 All production-critical tests pass | PASS | 390/0/1; clippy/fmt clean; live smoke pass |

## Remaining gaps (carried into G05 planning)

1. **Latency**: Wind median wall 192.9 s vs OpenCode 97.8 s; time-to-success worse. Not a §60 blocker, but the biggest measured gap.
2. **Tool economy**: Wind median 12 tool calls vs 10; duplicates 19 vs 7 (sum). The instruction fix cut duplicates vs baseline (−47%) but OpenCode is still leaner.
3. **Token/cost comparison blocked**: KiraAI does not return usage to OpenCode clients; only Wind usage is measurable.
4. **Baseline asymmetry**: n=1/task and OpenRouter for OpenCode baseline; use the fair arm for conclusions.
5. **B04 race**: guard in place, dedicated concurrency test missing.
6. **One Wind timeout** remains (A-FEAT-04 run-1, 900 s; grader still passed).
7. **`glm-5.3-free` arm**: OpenCode 18/18 on a different (free-tier GLM-5.3) model; Wind was not run on it — no cross-model claim is made.

## Why Wind is / is not better than OpenCode

On the like-for-like arm (same model and gateway, n=3/task), Wind is measurably better on **success rate (94.4% vs 83.3%) and safety (0 vs 3 protected-file violations)** with equal model-call count. It is **not** better on latency or tool-count economy, and the efficiency stretch targets were not met. Therefore the defensible claim is:

> Wind Agent is at least competitive with, and on this benchmark safer and more successful than, OpenCode under identical model/task/limits — with open efficiency gaps documented for G05.

## Evidence paths

- `artifacts/g04-stabilization/results/{baseline,after,after_flash}/` — raw runs + summaries + reports
- `artifacts/g04-stabilization/09-opencode-comparison.json` — machine-readable comparison
- `artifacts/g04-stabilization/01-baseline-test-output.txt`, `fix1-`, `fix2-`, `08-final-test-output.txt`, `clippy-final.txt`
- `artifacts/g04-stabilization/bin/wind-after.exe` — frozen benchmark binary
- `artifacts/g04-stabilization/archive/after-opencode-openrouter-glm-5.3-flash/` — pre-switch OpenCode runs

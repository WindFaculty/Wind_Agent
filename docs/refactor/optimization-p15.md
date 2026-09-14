# P15 — Agent Loop & Latency Optimization

P15 is the first phase allowed to change behavior (`wind_agnet_v2.md` §P15).
Correctness is not traded for speed. The priority order is:

```text
1. protected-file safety
2. correctness
3. completion correctness
4. fewer duplicate calls
5. lower latency
```

## 1. Deliverables

| Item | Where | Behavior |
|---|---|---|
| P15.1 `ToolCallFingerprint`, `RecentToolCallWindow`, `DuplicatePolicy` | `core/agent/wind-agent/src/execution/duplicate_calls.rs` | Same tool + same canonical args + same context → dispatch is skipped and the previous result is reused |
| P15.2 Loop detector | `core/agent/wind-agent/src/termination/loop_detector.rs` | Identical step repeated 3× or `A -> B -> A -> B` → nudge once, then `FAILED "loop detected"` |
| P15.3 Early completion | `core/agent/wind-agent/src/execution/execution_loop.rs` (`try_complete`) | A verification verdict is reused while no effectful action happened since it ran: a repeated failing verdict goes straight to the repair round (the same failing checks are not re-executed), and a passing verdict completes immediately without a redundant run |
| P15.4 Tool economy | `core/agent/wind-agent/src/execution/tool_economy.rs` | A bounded runtime digest (files read/written, last verification) is appended to the model context only when it changed |
| P15.5 Benchmark metrics | `CodingReport::{duplicate_calls, loop_signals}`, CLI JSON, benchmark harness | Success, wall time, tool calls, duplicate calls, tokens, protected violations |

The knobs live in `core/agent/wind-agent/src/domain/loop_policy.rs`
(`LoopPolicy`). Production uses `LoopPolicy::default()`; tests and a future
config file can disable one optimization at a time.

## 2. What counts as a duplicate

```text
same tool
+ same canonical arguments        (JSON keys sorted, path separators normalized)
+ same relevant context           (no effectful action since the call ran)
```

The window is invalidated by **every** effectful call (`mutates()` or
`spawns_process`). Suppression only applies to non-effectful calls, so a write
or `exec` is never skipped, and a read after a write is never treated as a
duplicate. The duplicate result is still a normal tool result message:

```json
{
  "tool_call_id": "...",
  "tool_name": "read_file",
  "ok": true,
  "duplicate": true,
  "previous_call_id": "...",
  "summary": "duplicate call suppressed: the previous result still applies",
  "previous_summary": "..."
}
```

Every proposed call still counts against `max_tool_calls`.

## 3. What counts as a loop

The detector observes the identity of model steps, not their count:

```text
A -> A -> A                 repeated identical tool step
A -> B -> A -> B            alternating cycle (e.g. read -> failing command)
```

Step identity is the canonical fingerprint of the proposed tool calls, so a
productive `edit -> test -> edit -> test` cycle with different edits never
triggers. Final text and unusable responses are not observed as cycles; the
bounded unusable-output recovery already owns them.

On the first detection the loop appends a nudge message and continues. If the
identical step appears again, the turn is finalized `FAILED` with a specific
reason (`loop detected (repeated step): ...`) instead of burning the whole
model-call budget. A loop can never end `COMPLETED`.

## 4. Metrics

Baseline reference (`docs/refactor/baseline.md` §4, same model, n=3, 6 tasks):

| Metric | Wind baseline | OpenCode |
|---|---:|---:|
| Success | 17/18 (94.4%) | 15/18 (83.3%) |
| Protected violations | **0** | 3 |
| Wall median | 192.9 s | 97.8 s |
| Tool calls median | 12 | 10 |
| Duplicate calls (sum) | 19 | 7 |

P15 records the same metrics plus the runtime-side counters:

- `duplicate_calls` — read-only calls suppressed by the runtime (per coding turn);
- `loop_signals` — loop detections observed by the detector (per coding turn).

They are exposed in the `wind task --json` report and mirrored into the
benchmark harness (`artifacts/benchmarks/agent-runtime-comparison/harness/bench.py`,
kept out of git by design) as `duplicate_calls_proposed`,
`duplicate_calls_suppressed` and `loop_signals`. The tracked helper
`scripts/kira_agent_benchmark.py inspect` reports the durable duplicate metric
directly from the transcript:

```sql
SELECT tool_name, arguments_json, COUNT(*) AS count
FROM model_tool_calls GROUP BY tool_name, arguments_json HAVING COUNT(*) > 1
```

Run the comparison harness (requires `KIRA_API_KEY`):

```powershell
$h = 'artifacts/benchmarks/agent-runtime-comparison/harness/bench.py'
python $h run --runtime windagent --mode efficiency --run 1
python $h report --mode efficiency
```

An offline plumbing dry-run (fake provider, never scored) can be done with
`WA_BENCH_UPSTREAM=http://127.0.0.1:18999/v1` and `--run 0 --no-grade`.

## 5. Correctness guards

| Guard | Where |
|---|---|
| Suppression never hides an effect | only `!effectful` calls enter the window; every effectful call invalidates it |
| A failed call is always retryable | `duplicate_calls.rs::check` suppresses only `succeeded` entries |
| Tool budget counts suppressed calls | `execution/tool_step.rs` increments before the budget check |
| Loop ends in `FAILED`, never `COMPLETED` | `execution_loop.rs` finalizes `FAILED` with the loop reason |
| Completion still requires deterministic verification | `try_complete` keeps the G04-12 rule; the cache only skips a re-run of an unchanged verdict |
| Cached verdict cannot go stale | `effect_revision` invalidates the cache on any effectful call |
| Model text is still untrusted | P15 adds no new completion path from model text |

## 6. Tests

```text
cargo test -p wind-agent              # unit: duplicate window, loop detector, economy
cargo test -p wind-runtime --test p15_optimization
```

Acceptance tests:

```text
duplicate_read_is_suppressed_and_reported
repeated_identical_read_fails_fast_as_a_loop
loop_nudge_lets_the_model_recover
alternating_cycle_is_detected
repeated_verification_failure_is_not_re_executed
```

Gates at P15 exit:

```text
cargo fmt --all -- --check                          PASS
cargo clippy --workspace --all-targets -- -D warnings   PASS
cargo test --workspace                              482 passed / 0 failed / 2 ignored
architecture tests (file size, boundaries, deps)    PASS
protected-file violation                            0
```

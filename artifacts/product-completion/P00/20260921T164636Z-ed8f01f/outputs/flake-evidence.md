# Flake evidence — `session_fairness_serves_a_late_session` (F4)

The runner reuses a run directory, so the failing `a02-full-suite` stdout log was
overwritten by the clean rerun. This file preserves the captured failure excerpt
and the triage commands.

## Captured failure (full-suite run, 2026-09-21 ~18:30Z)

Command: `scripts/runner.ps1 -Action start -Name a02-full-suite -Command "powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test.ps1" -Category unit -TimeoutSeconds 2700 -WorkDir D:\code_ca_nhan\WindAgent-p00-candidate`

Concurrent external process: the P00-A04 driver (`wind-host` + `wind.exe control`)
was running at the same time.

```text
---- session_fairness_serves_a_late_session stdout ----

thread 'session_fairness_serves_a_late_session' (10480) panicked at services\router\wind-router\tests\router_dispatch_wait.rs:671:5:
assertion `left == right` failed: the burst runs first
  left: "mreq_s1_1"
 right: "mreq_s1_0"
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

failures:
    session_fairness_serves_a_late_session

test result: FAILED. 9 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.59s
[test][FAIL] Rust unit/contract/component suite failed
```

## Triage runs

| Run | Command | Result |
|---|---|---|
| 20x exact test | `outputs/fairness-repeat.cmd` → `cargo test -p wind-router --test router_dispatch_wait session_fairness_serves_a_late_session -- --exact --test-threads=1` | 20/20 PASS, `fairness_failures=0` (`runner/flake-fairness/stdout.log`) |
| 15x whole binary | `outputs/dispatch-wait-repeat.cmd` → `cargo test -p wind-router --test router_dispatch_wait` | 15/15 PASS, `dispatch_wait_failures=0` (`runner/flake-dispatch/stdout.log`) |
| Clean full suite | `runner a02-full-suite` with no external load | PASS; `session_fairness_serves_a_late_session ... ok` |

## Interpretation

- The failure is not reproducible in 35 isolated runs.
- The one failure occurred while an unrelated CPU-heavy process ran concurrently.
- Root cause remains UNKNOWN; the two hypotheses (timing-sensitive test oracle
  vs. rare scheduler ordering race) need a load-controlled reproduction with
  scheduler tracing, which belongs to P12.

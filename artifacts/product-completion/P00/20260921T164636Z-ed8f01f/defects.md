# P00 defects and baseline findings

Run: `20260921T164636Z-ed8f01f`
Base: `ed8f01f` · Candidate: `3823f14` (final acceptance SHA)

## Defects fixed in P00

### D1 — Migration checksums depended on checkout line endings (HIGH)

- **Symptom**: `wind-host` refused every pre-existing database on a fresh Windows
  worktree: `migration 1 checksum mismatch: expected 3f613adb…, found 4ff96443…`.
- **Root cause**: `include_str!` embeds the checkout's bytes; with
  `core.autocrlf=true` a fresh checkout embeds CRLF, while the released database
  recorded the LF checksum. Migration identity changed with the checkout, not
  with the migration.
- **Impact**: existing user data (`.wind/state/wind.db`) becomes unopenable
  depending on how the repository was cloned/checked out.
- **Fix**: `0c0a2b1` — `migration::checksum` hashes LF-normalized SQL;
  `.gitattributes` pins `migrations/*.sql` to LF. Regression test
  `checksum_is_line_ending_independent`.
- **Verified**: P00-A04 upgrade path (v5 DB → v7, data preserved) and the
  existing `migrations` suite (6/6).

### D2 — Architecture guardrail violated by FX01 SQL in the composition root (MEDIUM)

- **Symptom**: full suite failed at
  `capability_crates_do_not_import_foreign_infrastructure`:
  `runtime/wind-runtime/.../chat_commands.rs` and `facade/agents.rs` contained
  `rusqlite::` outside the owner set.
- **Root cause**: the uncommitted FX01 work wrote `control_executions` SQL
  directly from `wind-runtime`.
- **Impact**: the repo's architecture debt policy (empty allowlist) was broken;
  full regression could not pass.
- **Fix**: `84f47b2` — new `wind-adapters::persistence::ControlExecutionRepository`
  owns the SQL; `wind-runtime` no longer depends on rusqlite in `[dependencies]`
  (moved to `[dev-dependencies]` for tests).
- **Verified**: architecture suite, `control_plane` 11/11, `wp03` 8/8 (+1 live
  ignored), `wind-runtime` lib 35/35, `wind-desktop` lib 45/45.

### D3 — Runner lost exit codes for batch-file commands (MEDIUM)

- **Symptom**: a runner command that was a `.cmd` file using `exit /b` exited
  the wrapper before `exitcode.txt` was written; the runner reported FAIL with
  an empty exit code even when the command passed.
- **Root cause**: invoking a batch file from a batch file transfers control
  unless `call` is used; the runner's wrapper never resumed.
- **Fix**: `ce82f80` — the wrapper invokes the command through a nested
  `cmd /c`, so the outer wrapper always records the exit code.

### D4 — `runner.ps1 -Action ignored` ignored `-WorkDir` and treated cargo stderr as fatal (LOW)

- **Fix**: `3823f14` — Push-Location to `-WorkDir`, run cargo with
  `ErrorActionPreference=Continue`, report the exit code. Ignored inventory:
  3 live-provider tests + 1 ignored doctest (see `acceptance-results.json`).

### D5 — Readiness claims exceeded evidence (MEDIUM)

- **Symptom**: `SUPPORT_MATRIX.md` declared `STABLE_PRODUCT_READY (WP00..WP13
  complete)` while native/live gates, packaging and the coding campaign were not
  accepted.
- **Fix**: `68b33c9` — classification lowered to `DEVELOPMENT_BASELINE`; every
  capability labelled `NOT_REVERIFIED`/`PILOT_ONLY`/`MOCK_VALIDATED` with the
  gate that must re-accept it, plus the P00 baseline findings.
- **Note**: `apps/supervisor/src/baseline.rs` still carries the historical
  `StableProductReady` variant; changing release classification is a P14B
  decision, recorded here as a known over-claim.

## Baseline findings without a code change

### F1 — `e2e_06_cancel_terminates_a_running_process` is no longer failing

- Historical WP reports (WA02–WA09) recorded this test failing deterministically
  in this environment and excluded it from full-suite runs.
- On candidate `3823f14` it passes 5/5 consecutive runs and the full `g04_e2e`
  target passes 10/10 (`--test-threads=1`), with no orphan child processes.
- P00 therefore re-includes it in the full suite; no product change was needed.
  If it regresses, the owner is the P01 cancellation work.

### F2 — Process-tree capture can include PID-recycling artifacts

- In the A05 timeout run, the captured tree included `AsusOSD.exe` whose stored
  `ParentProcessId` matched the runner's `cmd.exe` PID after PID reuse. It is an
  unrelated OEM process and was not killed.
- The runner kills the tree rooted at its own PID and its live descendants; the
  capture is diagnostic evidence, not proof of parentage. No orphan from the
  hung test remained.

### F3 — `ensure_principal` normalizes `display_name` to NULL

- The A04 fixture's `principals.display_name` was set to NULL by
  `WorkspaceService::ensure_principal` (upsert by design). `principal_id`,
  `kind` and `created_at` are preserved; this is not data loss.

### F4 — `session_fairness_serves_a_late_session` flaked once under external load

- **Observed**: full-suite run at 18:30Z failed with
  `assertion left == right failed: the burst runs first; left: "mreq_s1_1",
  right: "mreq_s1_0"` (`services/router/wind-router/tests/router_dispatch_wait.rs:671`).
  An external process (the A04 driver) was running concurrently with the suite.
- **Triage**: 20/20 passes with `--exact --test-threads=1`; 15/15 passes of the
  full `router_dispatch_wait` binary (10 tests, parallel); a clean full-suite
  rerun passed with the test green.
- **Root cause**: UNKNOWN. Hypothesis: timing-sensitive ordering assertion
  (250 ms backend sleep) that can be violated under external CPU load, or a rare
  scheduler ordering race in the router dispatch queue. Deciding evidence would
  be a loop that runs the full suite under controlled load with scheduler trace.
- **Owner**: P12 (scheduler/fairness). P00 does not remove or weaken the test;
  the failure excerpt and triage runs are preserved in
  `outputs/flake-evidence.md` (the runner run directory was reused, so the
  failing log itself was overwritten by the clean rerun).


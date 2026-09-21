# P00 handover report — baseline freeze, runner and clean regression

- **Phase**: P00 (plan `WindAgent_Completion_Plan_Real_Acceptance_v3.md` §4)
- **Run ID**: `20260921T164636Z-ed8f01f`
- **Source base SHA**: `ed8f01f07102d49e8f99c20b63dec6104814cfb0`
- **Candidate SHA**: `3823f147660c62ef1082d5d52b0f1096f1e288cf`
- **Candidate branch**: `integration/p00-baseline` (14 commits, not pushed)
- **Candidate dirty state**: clean (`git status --porcelain` empty)
- **Evidence publication**: this directory, committed after acceptance
- **Verdict**: `PASS` — all mandatory P00 acceptance (A01–A05) passed on the
  candidate SHA.

## 1. Baseline preservation

- Working tree at recon: HEAD `ed8f01f` on `main` (1 ahead of `origin/main`),
  38 tracked modified files and 22 untracked files, three worktrees
  (`WindAgent`, `WindAgent-audit-eea879a-independent`,
  `WindAgent-product-course-film-v1`).
- Full content backup before any Git operation:
  `C:\Users\Admin\AppData\Local\Temp\opencode\WindAgent-P00-backup-20260921T164636Z`
  (binary patch 157,687 bytes + 22 untracked files + SHA256 lists). The worktree
  hash re-verification after all commits: **0 mismatches**.
- No `reset`/`clean`/`checkout` was used on the primary tree. Thirteen paths
  (`course/*`, `evolution/*`, `schedule/*`) that `git status` reported as
  modified were content-identical stat-cache entries; staging them refreshed the
  cache with no content change.
- Change groups committed on `integration/p00-baseline`:
  1. `43e2819` FX01 durable control execution (migration 0007, protocol,
     runtime control/facade, host process E2E, docs)
  2. `e6ce7c7` router quota scope, stream invariants, budget ledger tests
  3. `dd71883` integrations: handshake errors, browser selectors, desktop lease,
     VS Code presentation
  4. `7d7d364` desktop delivery read path
  5. `74e04d0` schedule contract tests
  6. `2c8d386` adapters capability routing (P21)
  7. `f891738` remediation plans and reports
  8. `585d763` durable acceptance in `turn.submit` + redaction scheme references
  9. `410180e` background runner + `config/test-deadlines.json`
  10. `0c0a2b1` migration checksum fix (D1)
  11. `ce82f80` runner exit-code fix (D3)
  12. `84f47b2` control-execution SQL moved to adapters (D2)
  13. `68b33c9` readiness claims downgraded (D5)
  14. `3823f14` runner ignored-list fix (D4)

## 2. Production-path and contract changes in P00

| Change | Path | Type |
|---|---|---|
| Migration checksum is line-ending independent | `platform/wind-platform/src/database/migration.rs` | behavior fix |
| `migrations/*.sql` pinned to LF | `.gitattributes` | repo policy |
| Control-execution SQL owned by adapters | `adapters/wind-adapters/src/persistence/control.rs` (+`mod.rs`) | architecture fix |
| `wind-runtime` no longer depends on rusqlite in production | `runtime/wind-runtime/Cargo.toml` | dependency |
| Background suite runner + deadlines | `scripts/runner.ps1`, `config/test-deadlines.json` | tooling/config |
| Readiness classification lowered | `SUPPORT_MATRIX.md` | documentation |

No new protocol version, API or schema change was introduced by P00 itself;
migration 0007 registration was verified (see A04) and FX01 code was preserved.

## 3. Acceptance results

| ID | Expected | Actual | Verdict | Evidence |
|---|---|---|---|---|
| P00-A01 | Clean worktree, locked production build exit 0, hashes | Build exit 0 (45.5 s), six executables hashed, worktree clean | PASS | `outputs/a01-build-evidence.json` |
| P00-A02 | Full suite verdict + counts, ignored explained | 225 binaries, 1807 passed, 0 failed, 4 ignored; deps/schema/catalog/python pass | PASS | `runner/a02-full-suite/stdout.log`, `outputs/a02-suite-summary.json` |
| P00-A03 | Excluded cancel test runs; child stops; no orphan | `e2e_06` 5/5; `g04_e2e` 10/10; zero orphans | PASS | `runner/a03-e2e06-repeat/stdout.log`, `runner/a03-g04e2e-all/stdout.log` |
| P00-A04 | Old DB upgrade + fresh DB, data preserved, host r/w | v5→v7 upgrade, fixture rows preserved, host create/list works; fresh DB at v7 | PASS | `outputs/a04-*.json`, `logs/a04-driver.log` |
| P00-A05 | Runner reports TIMEOUT, captures log/PID, cleans tree | TIMEOUT with exit null, 7-process tree captured and terminated | PASS | `runner/a05-hung/state.json`, `outputs/a05-wait-output.json` |

## 4. Test totals (candidate `3823f14`)

| Suite | Result |
|---|---|
| Rust unit/contract/component (225 binaries) | 1807 passed, 0 failed, 4 ignored |
| Dependency checks | PASS |
| Schema drift | PASS |
| Capability catalog drift | PASS |
| Python (`uv run --locked pytest`) | 14 passed |
| Ignored (not counted as pass) | 3 live-provider tests (`BLOCKED_EXTERNAL`: no key), 1 ignored doctest |
| Timeout | A05 deliberate fixture timeout only; no suite timeout |
| Not run | all `#[ignore]` live tests; native/live gates belong to later phases |

## 5. How to reproduce

```powershell
git switch integration/p00-baseline           # candidate 3823f14
git worktree add ..\WindAgent-p00-candidate 3823f14
cd ..\WindAgent-p00-candidate
cargo build --workspace --locked              # P00-A01

# P00-A02 (background, pollable, deadline-enforced)
powershell -File D:\code_ca_nhan\WindAgent\scripts\runner.ps1 -Action start -Name a02-compile `
  -Command "cargo test --workspace --locked --all-features --no-run" -Category build `
  -WorkDir (Get-Location).Path
powershell -File D:\code_ca_nhan\WindAgent\scripts\runner.ps1 -Action wait -Name a02-compile
powershell -File D:\code_ca_nhan\WindAgent\scripts\runner.ps1 -Action start -Name a02-full-suite `
  -Command "powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test.ps1" -Category unit `
  -TimeoutSeconds 2700 -WorkDir (Get-Location).Path
powershell -File D:\code_ca_nhan\WindAgent\scripts\runner.ps1 -Action wait -Name a02-full-suite

# P00-A03
cargo test -p wind-runtime --test g04_e2e -- --test-threads=1

# P00-A04 (fixture + driver)
python <temp>\p00-a04-prep.py
powershell -File <temp>\p00-a04-driver.ps1

# P00-A05
powershell -File D:\code_ca_nhan\WindAgent\scripts\runner.ps1 -Action start -Name a05-hung `
  -Command "powershell -NoProfile -ExecutionPolicy Bypass -File outputs\hung-test.ps1" `
  -Category e2e -TimeoutSeconds 15
powershell -File D:\code_ca_nhan\WindAgent\scripts\runner.ps1 -Action wait -Name a05-hung
```

Fixture/driver scripts used are preserved in `outputs/` and the backup directory
listed in `preservation-manifest.json`.

## 6. Defects fixed

| ID | Defect | Fix | Regression test |
|---|---|---|---|
| D1 | Migration checksum depended on checkout line endings (old DB unopenable) | `0c0a2b1` | `migration::tests::checksum_is_line_ending_independent` + `migrations` suite 6/6 |
| D2 | `rusqlite` imported by the composition root | `84f47b2` | `forbidden_imports` architecture suite |
| D3 | Runner lost exit codes for batch commands | `ce82f80` | A05 + repeat runs |
| D4 | `runner -Action ignored` ignored workdir/stderr | `3823f14` | ignored inventory produced |
| D5 | `STABLE_PRODUCT_READY` claim exceeded evidence | `68b33c9` | documentation review |

Full detail, including findings F1–F4, in `defects.md`.

## 7. Known limitations and prerequisites

- Live provider tests were not run: no API key in this session. They stay
  `BLOCKED_EXTERNAL` for P02. No fixture was used to close them.
- Native capabilities (Edge, VS Code, UIA, WGC/WASAPI, Blender, Unreal, Unity,
  Meshy) were not exercised; the capability matrix shows most integration crates
  are dev-dependencies only and not reachable from `wind-host` today (P03).
- F4 flake (`session_fairness_serves_a_late_session`) is recorded as UNKNOWN
  with owner P12.
- The supervisor release enum still says `StableProductReady`; the release
  decision is deferred to P14B.
- Real cost of P00: 0 (no paid provider call). Usage/cost for later phases:
  UNKNOWN until P02.

## 8. Phase verdict and next phase

**P00 PASS.** Baseline is reproducible (base `ed8f01f` → candidate `3823f14`),
the full suite has a clean verdict on the candidate, `e2e_06` is re-included and
green, the old-DB upgrade path works after the checksum fix, and the runner
enforces deadlines without killing suites on a poll timeout.

**P01 is unlocked** (durable execution/cancel/recovery). Its prerequisites are
met: candidate branch, runner, migration compatibility and the capability matrix.

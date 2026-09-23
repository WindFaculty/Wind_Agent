# Test summary

Baseline: HEAD `df83f940be90b21c2802b9df7e49e3885aa353f8`; clean before audit.

| Command | Result | Evidence |
|---|---|---|
| `rtk cargo check --workspace --locked` | PASS | 15 crates recompiled; dev profile finished 26.70 s |
| `rtk cargo test --workspace --locked` | FAIL, incomplete workspace | Last target `windows_sandbox`: 1 pass, 5 fail, 1 ignored. RTK displayed 27 target summaries before exit: 227 pass, 5 fail, 1 ignored total observed, not a full-workspace total. |
| `rtk cargo test --workspace --locked --no-fail-fast` | Incomplete aggregate | Exercised later targets and exposed additional failure clusters, but RTK did not return a final total after Cargo exited; interrupted wrapper and stopped test-spawned orphan host/plugin processes. Do not count as PASS or a complete aggregate. |
| `rtk proxy python artifacts/current-state-audit/20260923-1525/run_regression.py` | FAIL, complete sweep | Cargo exit 101; 210 test targets with result; **1713 passed, 41 failed, 9 ignored**; 506.6 s. Raw log `full-regression.raw.log`, machine count `full-regression.counts.txt`. |
| `rtk proxy .\target\debug\wind.exe --json doctor` | PASS (diagnostics only) | 15 checks pass; default scripted provider; storage schema v5 with 4 pending migrations. Not a live provider or migrated runtime acceptance. |
| `rtk cargo build -p wind-desktop-app --locked` | PASS | Dev build finished in 0.36 s, 0 crates recompiled. This does not verify installer/package build. |

Test credibility: fixture tests and compile success are not live provider, Edge, Windows UI, screen capture, AppContainer isolation or real external app acceptance. Specific false positives are documented in `FINAL_REPORT.md` §6.

The desktop frontend is bundled `apps/desktop-app/ui/index.html` + `app.js`, with no `package.json` found under `apps`; there is no separate Node frontend build script. `cargo-tauri` is not installed in PATH, so installer/package creation was not run. `cargo check --workspace` did check the Tauri crate's Rust code.

Failure clusters (all 41 accounted for): **31** coding/desktop/host/runtime acceptance cases with sandbox-denied process verification or process effect (trace `hard.deny.sandbox_unavailable`), **5** direct AppContainer profile registration cases (`CreateAppContainerProfile` `0x80070002`), **1** inconclusive outbound-network baseline, **3** OS Credential Manager cases (`CredWriteW` 1312), **1** plugin child-tree lifecycle assertion. The 31 and 5 share the unavailable sandbox as an immediate dependency; the OS cause of profile creation is not established. The 9 ignored tests are not counted as passes. No test timed out at the Cargo command level; the earlier RTK wrapper's lack of an aggregate was handled by the direct-PID runner, not counted as a test timeout.

The raw log contains several explicitly ignored live OpenRouter/provider smoke tests (for example `g03_live_openrouter_smoke` and `live_smoke_against_the_router_binary`). Thus the 1713 passes provide broad deterministic coverage, not proof of a real model request. `full-regression.counts.txt` lists all 41 named failures and the last raw-log lines list the 17 failing test targets.

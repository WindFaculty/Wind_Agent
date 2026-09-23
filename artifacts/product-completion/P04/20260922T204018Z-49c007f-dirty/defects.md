# P04 defects and blockers

## D1 — Installer and shortcut acceptance unavailable

- **Status:** BLOCKED_EXTERNAL
- **Evidence:** `cargo tauri --version` exits 1 because `cargo-tauri` is not installed.
- **Impact:** No NSIS bundle/shortcut was produced. P04-A01 and the packaged GUI portions of A03–A06 remain unverified.
- **Next action:** Install the Tauri CLI, run `scripts/package-desktop.ps1`, then repeat the GUI acceptance against the produced bundle.

## D2 — Live coding acceptance unavailable

- **Status:** BLOCKED_EXTERNAL
- **Evidence:** P04-A02 is ignored unless `OPENROUTER_API_KEY` and an authorized live budget/network are available.
- **Impact:** No live model fix, provider usage, or cost evidence is claimed.

## D3 — Full workspace regression blocked by AppContainer availability

- **Status:** BLOCKED_EXTERNAL
- **Evidence:** After fixing the missing `wind-desktop-app` dependency policy, `cargo test --workspace --locked -- --test-threads=1` passed the architecture suite and preceding tests, then failed four `wind-adapters/tests/windows_sandbox.rs` cases. The code derived the SID (`derive hr=0`) but Windows profile creation returned `create hr=0x80070002`. `ProfSvc` is running and the current user's `LOCALAPPDATA` and `Packages` directories exist, so these checks do not identify the missing object/resource. Cargo fail-fast stopped the remaining workspace tests. See `outputs/p04-workspace-after-policy.log` and `outputs/p04-appcontainer-env-probe.txt`.
- **Impact:** The final full workspace test gate is incomplete. The failure occurs before the sandboxed child starts, so the four isolation assertions did not run. The architecture dependency-direction suite, P04 app suite, and all-target compile check passed. A prior runtime-only diagnostic also reported the `wind-blender-plugin.exe` test binary missing under `target/debug/deps`; that was not reached by the final workspace run.

## D4 — Native GUI behavior not manually verified

- **Status:** NOT_RUN
- **Evidence:** Process tests exercise AppCore, the real host process, named-pipe control, and the router process. They do not open or interact with a packaged Tauri window.
- **Impact:** Visual run-tree rendering, shortcut launch, OS credential entry, and button interaction still need product acceptance.

## D5 — Run-tree hierarchy follows stored session rows

- **Status:** KNOWN_LIMITATION
- **Evidence:** The current session read model has turns, task rows, and agents, but task rows do not contain parent task IDs.
- **Impact:** The UI renders session run → turn → task rows plus agents; it cannot display an arbitrary nested task DAG.

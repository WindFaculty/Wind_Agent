# P04 handover — Desktop coding alpha

- **Plan:** `WindAgent_Completion_Plan_Real_Acceptance_v3.md` §8
- **Run ID:** `20260922T204018Z-49c007f-dirty`
- **Source base SHA:** `49c007f26848fa0b3566cbe7d208a03f183e0578`
- **Candidate SHA:** none; working tree is dirty
- **Verdict:** **BLOCKED**. The release app/host/router binaries build and P04 process acceptance passes, but the packaged GUI, live A02, and final full-workspace regression gates remain open.

## Implemented

- Added a Windows packaging script and packaging-only Tauri sidecar configuration for the desktop app, host, and router.
- Added mission constraints and acceptance-criteria inputs, retained duplicate-submit protection, and rendered durable turn/task/agent rows from host snapshots.
- Added a bounded router-progress cache keyed by logical model-request ID. The operation view can show the router cooldown state and retry estimate without inferring progress from an active execution.
- Added an explicit `wind-desktop-app` architecture dependency policy and verified the dependency-direction suite.
- Kept unsupported controls disabled with a reason; used text nodes for dependency/task data and escaped dynamic deliverable content.
- Centralized diagnostic redaction and persisted bounded, redacted execution failure details so invalid credentials and verifier outcomes do not become false completion.
- Updated desktop test doubles for the expanded snapshot and operation views.

## Verification

| Check | Result |
|---|---|
| `cargo check --locked -p wind-desktop-app -p wind-host -p wind-cli` | PASS |
| `node --check apps/desktop-app/ui/app.js` | PASS |
| `cargo test --locked -p wind-desktop-app -- --test-threads=1` | PASS: 7 unit tests; 5 P04 process checks; 1 live A02 ignored |
| `cargo build --locked --release -p wind-desktop-app -p wind-host -p wind-router` | PASS; executable digests in `manifest.json` |
| `cargo check --workspace --locked --all-targets` | PASS, 0 errors; one unrelated unused-import warning |
| Tauri packaging | BLOCKED: `cargo-tauri` is not installed |
| Dependency-direction architecture suite | PASS: 2 tests, including the new desktop app policy |
| Full workspace tests | BLOCKED_EXTERNAL: 4 Windows AppContainer tests failed because profile `WindAgent.Sandbox` could not be created/resolved (`0x80070002`); Cargo fail-fast stopped the remaining workspace |

## Acceptance summary

The process acceptance suite covered onboarding probes, task survival after AppCore reopen, host generation/resnapshot, a real router cooldown/cancel path using a local 429 fault boundary, and invalid-credential failure/redaction. The checks did not launch the packaged Tauri window or verify a shortcut, so those are process-level passes rather than completed product acceptance.

P04-A02 remains blocked because no live provider credential and authorized budget/network were supplied. P04-A01 and the UI portions of A03–A06 remain blocked until the installer is built and exercised. The full-workspace test gate also remains open because the Windows AppContainer profile is unavailable; after the policy fix, the workspace command passed architecture checks before stopping at those Windows-specific tests.

## Artifacts

- `manifest.json` — source, build, environment, executable hashes, verdict
- `acceptance-results.json` — acceptance-by-acceptance evidence and verdicts
- `cause-analysis.md` — detailed failure chain, evidence, and confirmed versus unresolved causes
- `commands.jsonl` — verification commands and exit codes
- `outputs/` — test/build/check summaries and packaging prerequisite
- `defects.md` — open blockers and known limitation

## Decision

P04 is **not closed**. Build the NSIS bundle, exercise the packaged GUI and shortcut with an OS-stored credential, run the live A02 fix under authorized budget, and complete workspace regression on a Windows environment with the required AppContainer/plugin setup before assigning `DESKTOP_CODING_ALPHA`.

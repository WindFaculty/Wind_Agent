# P04 investigation — 2026-09-22 UTC

## AppContainer

**Direct failure:** `CreateAppContainerProfile` returns HRESULT `0x80070002` before any sandboxed child runs. `DeriveAppContainerSidFromAppContainerName` returns `0x00000000`; `GetAppContainerFolderPath` returns `0x80070002` both before and after create. These are the API return values, not `GetLastError`. The isolated P/Invoke probe uses the same three strings and zero capabilities as Rust. Its production-name, serial, four-process and unique-name runs all reproduce the result (`outputs/{profile-context,serial,parallel,unique}.json`). The name is within the documented 64-character ASCII pattern; display and description are within 512/2048 characters. The probe frees both returned SIDs with `FreeSid` and only deletes a diagnostic profile if its create call succeeded. None did.

**Profile context:** The current token is `CodexSandboxOffline` (SID ending `-1004`), is not in the Administrators role, and has no impersonation. `HKLM\...\ProfileList\...-1004` maps it to `C:\Users\CodexSandboxOffline`, but its `HKEY_USERS\...-1004` hive is not loaded. `USERPROFILE` and `LOCALAPPDATA` point at `C:\Users\Admin`, whose profile is SID ending `-1001`. The `Admin\AppData\Local\Packages` directory exists, but that is not the current token's profile. The Windows AppModel event log has prior successful AppContainer create/delete events for SID `...-1001`, a distinct user. This is strong evidence of a mismatched, incompletely loaded execution profile. [Microsoft describes user hives under HKEY_USERS](https://learn.microsoft.com/en-us/windows/win32/sysinfo/registry-hives) and notes that `CreateProcessAsUser` does not load the user's profile hive automatically in [LoadUserProfile](https://learn.microsoft.com/en-us/windows/win32/api/userenv/nf-userenv-loaduserprofilea).

**Root cause: UNKNOWN at resource level.** The unloaded hive and wrong environment path explain why this token cannot be treated as a normal interactive user. A file/registry trace of the failing call or a controlled run with this same SID after its profile is loaded is still needed to prove the exact resource behind `0x80070002`. No profile, registry, ACL, protection setting or privilege was changed. The product continues to fail closed.

| Hypothesis | Distinguishing test | Result | Conclusion |
|---|---|---|---|
| Rust integration passes malformed arguments | Direct P/Invoke call with identical name/display/description and zero capabilities | Same `0x80070002` | Rust argument marshaling is not sufficient to explain failure |
| Production profile name is stale or corrupt | Create unique diagnostic name | Same `0x80070002`, no profile appears | Name-specific corruption unlikely |
| Concurrent creation race | Two serial and four separate parallel processes | All return `0x80070002` | Race not required for failure |
| Base LocalAppData/Packages directory missing | Read-only existence checks | Both exist, but belong to Admin, not token SID | Earlier directory check was misleading |
| Current user's profile is ready | Compare token SID, ProfileList, HKEY_USERS and environment | Hive absent; environment points to another user | Strong environment-level suspect, exact resource unproven |

The Rust SID ownership path leaked the derived SID when creation succeeded or failed. `platform/wind-platform/src/os/windows/sandbox.rs` now calls `FreeSid` on those paths and labels profile-check errors with the tested name. This corrects a proven integration defect but does not change the provisioning HRESULT. `adapters/wind-adapters/tests/windows_sandbox.rs` now prevents the helper and unavailable network baseline from counting as passes, requires `whoami` to run before treating token output as evidence, and uses a real workspace marker in the fail-closed case. The remaining sandbox behavior cannot be accepted until the child actually runs and the write, read-only and network assertions pass.

Final isolated reruns: the four originally failing tests each returned exit code 1. The entire `windows_sandbox` binary returned 1 passed, 5 failed, 1 ignored. The added fifth failure is the unavailable outbound network baseline, now reported as a test failure rather than a false pass. The fail-closed marker test passed and the child helper is ignored in the parent process (`outputs/sandbox-final.txt`).

## Installer and GUI

The repository uses Tauri v2 (`tauri` 2.11.6 in `Cargo.lock`, `tauri-build` 2.x, schema v2). `tauri.conf.json` targets NSIS and `scripts/package-desktop.ps1` prepares host/router sidecars. `cargo-tauri` is absent. Attempting `cargo install tauri-cli --version '^2' --locked` failed because `index.crates.io:443` is unreachable. There is no cached `tauri-cli` source or `makensis.exe` on PATH. No installer, shortcut, installer checksum or packaged-window UI observation was produced. Process-level AppCore tests remain separate evidence and cannot establish GUI acceptance.

The final release executable build passed; paths and SHA-256 values are in `outputs/release-build.txt`. These binaries are not a packaged GUI installer.

## A02 live

A provider credential is present in the inherited environment but was not used. `api.openrouter.ai` DNS resolution fails in this execution environment, and no approved cost ceiling or enforceable request/token limits were supplied. No live request was sent. A02 is BLOCKED, not PASS or SKIP-as-PASS.

## Gate results and other blockers

- `cargo check --locked --workspace --all-targets`: exit 0 after final source changes.
- Dependency-direction and forbidden-imports: four tests pass after `tests/architecture/forbidden_imports.rs` grants `tauri::` only to the legitimate `wind-desktop-app` owner. The earlier full run had exposed this missing owner policy.
- Full `cargo test --locked --workspace --all-targets --no-fail-fast`: Cargo completed 173 binaries, 1710 passed, 43 failed, 8 ignored in 19 failed suites (`outputs/workspace-summary.json`). This run preceded the final owner-policy and FreeSid cleanup edits; the affected policy suites and all-target compile were rerun afterward. **Full workspace verdict is FAIL.**
- The static file-size suite still fails on the existing dirty candidate: `apps/desktop-app/src/core.rs` is 1435 LOC and `runtime/wind-runtime/src/control/handler.rs` is 1008 LOC, above the 1000-LOC policy. Both files were already modified before this investigation. No debt exception was added.
- Several host/runtime verification failures show `cmd /C check.cmd` exited without a code and are consistent with the AppContainer blocker; the full log does not prove every failure shares that cause. The P01 cancel case reached `FAILED` due to a missing verification plan and needs a separate reproduction.
- `p02_credential_durability` fails at `CredWriteW` code 1312 under this noninteractive token. The code path and token profile context are evidence; no OS credential store was changed.
- Some CLI/desktop/integration tests report missing `target/debug/deps/wind-blender-plugin.exe`. The plugin is a separate binary target in `wind-integration-blender`; this run did not build/stage it at that expected path. This is a separate test prerequisite, not the cause of AppContainer HRESULT.
- `cargo build --locked --release -p wind-desktop-app -p wind-host -p wind-router`: exit 0. Installer build remains BLOCKED because the Tauri CLI/NSIS toolchain cannot be obtained here.

## Candidate and next steps

The original working tree already had broad P00–P04 uncommitted changes (201 tracked files plus untracked plan, packaging configuration and prior P04 artifacts). HEAD was `49c007f26848fa0b3566cbe7d208a03f183e0578`; it is **not** a SHA of the dirty candidate. `candidate-manifest.json` identifies the current tracked patch and untracked source files by SHA-256. This run changed the two sandbox Rust files, the Tauri import policy and added diagnostic/manifest/log-summary scripts; prior changes were preserved.

To unblock sandbox acceptance, run the diagnostic script in a normal interactive Windows session whose token SID, loaded HKEY_USERS hive and profile paths agree. Capture Process Monitor or equivalent file/registry trace only if `CreateAppContainerProfile` still fails; correlate a candidate failure with the returned HRESULT. Then rerun the four formerly failing cases and the entire `windows_sandbox` binary with a reachable network baseline. To unblock GUI acceptance, provide a reachable source for a compatible Tauri CLI and NSIS toolchain, build and install the bundle, then perform the shortcut/window A01 and A03–A06 scenarios with UI evidence. A02 additionally needs reachable provider DNS/network and explicit cost/request/token approval.

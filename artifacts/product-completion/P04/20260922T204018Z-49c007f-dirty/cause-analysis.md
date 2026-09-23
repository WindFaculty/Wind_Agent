# P04 cause analysis

- **Run:** `20260922T204018Z-49c007f-dirty`
- **Overall:** BLOCKED; this report separates confirmed failures from unverified product behavior.

## 1. Workspace regression: AppContainer profile creation fails

### What happened

After the missing architecture policy was added, the dependency-direction suite passed. The full workspace run then reached `wind-adapters/tests/windows_sandbox.rs` and failed 4 of its 7 tests:

- `appcontainer_confines_writes_to_the_workspace`
- `appcontainer_profile_reuse_survives_concurrent_processes`
- `appcontainer_token_has_no_network_capability_sids`
- `read_only_profile_denies_workspace_writes`

Each failed before the sandboxed child process launched. The error was `AppContainer profile WindAgent.Sandbox is unavailable (create hr=0x80070002, derive hr=0x00000000)`. The other 3 test names passed, but that is not evidence that all sandbox behavior worked: `appcontainer_child_launch` returns immediately in the parent process; the network-egress test can return early when its unsandboxed network baseline is unavailable; and the fail-closed planning test uses a nonexistent workspace path.

### Failure path

`platform/wind-platform/src/os/windows/sandbox.rs` derives a SID, checks whether the profile is registered, and, if absent, calls `CreateAppContainerProfile`. The observed `derive hr=0` shows SID derivation succeeded. The code then took the profile-creation path, and that Windows API call returned `0x80070002`. Windows defines the low-word code `2` as `ERROR_FILE_NOT_FOUND` (the system cannot find the specified file). `CreateAppContainerProfile` is the Windows API that creates a per-user, per-app AppContainer profile. [Microsoft API documentation](https://learn.microsoft.com/en-us/windows/win32/api/userenv/nf-userenv-createappcontainerprofile), [Windows system error codes](https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes--0-499-).

### Root cause confidence

**Confirmed:** the failure is at Windows AppContainer profile provisioning, before `CreateProcess` or any workspace ACL/isolation assertion. It is not a Rust compile failure or a P04 UI test failure.

**Not identified:** the logs do not reveal which underlying file, registry entry, or Windows profile-store resource caused `ERROR_FILE_NOT_FOUND`. Read-only checks found `ProfSvc` running and both `LOCALAPPDATA` and `LOCALAPPDATA\Packages` present. Those checks rule out a stopped profile service and absent base directories, but do not rule out a deeper profile-store, ACL, or host configuration issue. No source-level defect has been proven by the available trace, so this should not be described as definitively an OS-only problem until the same API call is traced on a fully initialized Windows user profile.

The four failed tests all share the same profile-creation error, so the concurrent reuse failure is downstream of the initial provisioning failure; it does not show that profile reuse itself is broken. Cargo's default fail-fast stopped the remaining workspace tests after this integration-test binary failed. A separate earlier `wind-runtime` diagnostic also reported a missing `wind-blender-plugin.exe` test binary in `target/debug/deps`; that issue was not reached by this final workspace run.

## 2. Earlier architecture failure: missing policy (resolved)

The first workspace retry failed because the architecture checker requires every workspace member beginning with `wind-` to have an explicit policy. `wind-desktop-app` had been added to the workspace, but only `wind-desktop` had a policy. I added the new app policy, allowing its three internal dependencies (`wind-desktop`, `wind-platform`, `wind-runtime`) and Tauri at the executable boundary. Both dependency-direction tests now pass. This is no longer a P04 blocker.

## 3. Packaged GUI acceptance: Tauri CLI unavailable

`cargo tauri --version` returned “no such command: tauri”. The release executables were built, but no NSIS installer or shortcut was produced. Consequently, the process tests do not prove shortcut launch, renderer behavior, OS credential entry, or actual UI button interactions. P04-A01 and the packaged-GUI parts of A03–A06 remain unverified.

### Effect on P04-A01–A06

| ID | What the process test proved | Product acceptance still missing |
|---|---|---|
| A01 | Machine probes, credential reference handling, and host readiness through AppCore. | Launch from shortcut, Tauri onboarding, and OS credential-store persistence through the GUI. |
| A02 | Nothing; the live test was ignored. | Real provider request, file diff, verifier result, output, and cost evidence. |
| A03 | Dropping/reopening AppCore retained the host task and did not duplicate submission. | Kill/reopen the packaged renderer while the task runs. |
| A04 | Real host restart changed generation and triggered resnapshot through AppCore. | Observe reconnect and resnapshot in an open packaged window. |
| A05 | Real host/router processes observed local HTTP 429 cooldown; health stayed responsive and cancel reached `CANCELLED`. | Trigger and cancel the wait through the Tauri controls; this was a local fault server, not a live provider. |
| A06 | An unresolvable credential reference failed without false completion; diagnostic text was checked for secret redaction. | Exercise offline/verifier distinctions in the packaged UI. |

Thus, process-level PASS results do not become full product-acceptance PASS results: the oracle in §8 requires interaction with the actual desktop app.

## 4. Live coding acceptance: no authorized provider run

P04-A02 was ignored by the acceptance suite because `OPENROUTER_API_KEY` and authorized network/budget were unavailable. No live model request, disk diff, verifier result, or provider-cost evidence was produced. The local HTTP 429 test for A05 exercised real `wind-host` and `wind-router` processes, but it is not a live provider run.

## 5. Candidate provenance

The workspace already contains broad uncommitted P00–P03 changes alongside P04 changes. The run therefore has `candidate_sha: null`; release binary hashes are recorded, but they are not tied to a clean committed candidate. This is a reproducibility/acceptance limitation rather than the cause of the AppContainer failure.

## Evidence

- `outputs/p04-workspace-after-policy.log` — final workspace run and AppContainer failures.
- `outputs/p04-appcontainer-env-probe.txt` — sanitized, read-only Windows profile environment checks.
- `outputs/p04-desktop-app-tests.log` — 7 unit tests and 5 process acceptance passes; live A02 ignored.
- `outputs/packaging-prerequisite.txt` — unavailable Tauri CLI.
- `acceptance-results.json` — acceptance IDs and verdicts.

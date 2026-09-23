# Failures and unproven acceptance

## F-01 — Desktop default mission does not run

- Command/test: source trace, not a runtime command.
- Call sites: `apps/desktop-app/src/core.rs:568`; `apps/desktop/src/plane.rs:120-147`; `runtime/wind-runtime/src/control/handler/request_support.rs:46-55`; `runtime/wind-runtime/src/control/handler.rs:277-290`.
- Symptom: a mission with no verification command creates a `CREATED` task and no `operation_id`.
- Immediate cause: request lacks both `verify` and `execute: true`.
- Root cause: UI/control contract mismatch; fake client's unconditional operation obscures it (`apps/desktop/src/testing.rs:100-122`).
- Category/impact/confidence: implementation + test; ordinary desktop coding mission; high source confidence.
- Fix direction: set explicit execution intent or call `TaskExecute`; test through host control plane.

## F-02 — Google provider cannot be selected

- Source: `runtime/wind-runtime/src/composition/providers.rs:205-210`.
- Symptom/root cause: native Google protocol branch intentionally returns "not implemented yet"; production model build fails for that instance.
- Category/impact/confidence: implementation; Google route unavailable; high.

## F-03 — AppContainer acceptance fails on this Windows host

- Command: `rtk cargo test --workspace --locked`.
- Test target: `adapters/wind-adapters/tests/windows_sandbox.rs` (1 pass, 5 fail, 1 ignored).
- Four failures: `appcontainer_token_has_no_network_capability_sids`, `read_only_profile_denies_workspace_writes`, `appcontainer_confines_writes_to_the_workspace`, and `appcontainer_profile_reuse_survives_concurrent_processes` cluster around profile provisioning; concurrent test child exits 101.
- API/call site/input: `DeriveAppContainerSidFromAppContainerName` and `CreateAppContainerProfile` in `platform/wind-platform/src/os/windows/sandbox.rs:72-136`, name `WindAgent.Sandbox`, no capability SIDs passed to creation.
- Observed HRESULT: derive `0x00000000`, create `0x80070002`; `profile_registered` checked `GetAppContainerFolderPath` before creation and found no registered profile.
- Immediate cause: the required profile cannot be registered; `ProcessManager::run` returns `SandboxUnsupported`, and the test panics at `windows_sandbox.rs:40-42`.
- Root cause: **ROOT CAUSE NOT YET PROVEN**. The HRESULT is compatible with a missing OS registration dependency or sandbox restriction, but source and log do not distinguish those. The test has no evidence of a child running unrestricted; fail-closed test passes.
- Category/impact/confidence: runtime/host dependency; sandboxed process tools unavailable here; high for immediate cause, low for OS root cause.
- Fix direction: inspect Windows profile/registry/service prerequisites and run a minimal native registration probe on a permitted host; then rerun isolation acceptance. Do not bypass sandbox.

## F-04 — Network isolation differential probe is inconclusive

- Test: `appcontainer_denies_network_egress`, `adapters/wind-adapters/tests/windows_sandbox.rs:103-125`.
- Observed: unsandboxed `curl.exe ... http://1.1.1.1/` returned empty/`000`, causing the explicit `INCONCLUSIVE` assertion at line 111. The sandboxed egress assertion was never reached.
- Root cause of missing outbound baseline: **ROOT CAUSE NOT YET PROVEN**; network restriction is plausible but not demonstrated by this result.
- Category/impact/confidence: test environment/acceptance; egress isolation remains unproven; high for test sequence.

## F-05 — Coding/desktop verification regressions (cluster under investigation)

- Full sweep (`cargo test --workspace --locked --no-fail-fast`) has reported failures in `g04_task_with_verification_completes_and_reports_evidence` (`apps/cli/tests/g04_cli.rs:168-192`), `p27_human_mode_renders_clean_steps` and `p27_json_mode_is_clean_and_parseable` (`apps/cli/tests/p27_coding_ux.rs:122-206`), `ac06_coding_task_loop` (`apps/cli/tests/p33_windows_acceptance.rs:360`), and two `wp04_desktop_app` system tests (`tests/system/wp04_desktop_app.rs:281-303,614`).
- Common observation: scripted model reads and modifies `bug.txt`; verifier returns `FAILED` with `verification failed and repair budget exhausted`, despite an explicit `cmd /C check.cmd` plan. The desktop deliverable shows one modified file, two tool calls, one verification run, zero required/passed/failed checks, and terminal `FAILED`.
- Immediate cause established: process verification did not produce an exit status. Host process tests expose `required_command` detail `command cmd /C check.cmd exited None state=""` and terminal `FAILED` (`tests/system/p01_execution_lifecycle.rs`; `tests/system/wp03_goal_deliverable.rs` output). The runtime E2E trace shows the policy decision `hard.deny.sandbox_unavailable`, `reason: sandbox profile workspace-write is unavailable for this operation` (`runtime/wind-runtime/tests/g04_e2e.rs:241` test output). Thus the shared upstream blocker for these verifier failures is **proven** to be sandbox unavailability. `run_process` requires the denied process (`adapters/wind-adapters/src/tools/concrete/verify.rs:90-106`).
- Secondary implementation root cause (proven from source): the pipeline converts tool errors into a completed dispatch result with data `{ok:false,error:...}` (`adapters/wind-adapters/src/tools/pipeline/execution.rs:267-282`); `VerificationRunner::run_criterion` sets `executed:true` for any completed result (`capabilities/agent/wind-agent/src/verification/runner.rs:127-141`); `plan::evaluate` only reads `exit_code`, `state`, `stdout`, `stderr`, not `error` (`verification/plan.rs:89-113`). This masks the actionable tool failure as `exited None state=""` and calls an unlaunched check "executed".
- Root cause of the AppContainer OS registration failure: **ROOT CAUSE NOT YET PROVEN**. Fix direction: repair host sandbox provisioning; also preserve policy/tool failure detail and mark the verification check unexecuted when policy denies or tool execution fails.
- Category/impact/confidence: acceptance/runtime plus verifier error propagation; coding task cannot complete on this host; high for the sandbox policy dependency and masked-error logic.

## F-06 — Windows credential store writes fail

- Full sweep reports `auth_lifecycle` and `setup_non_interactive_creates_config` (`apps/cli/tests/p25_first_run_and_auth.rs:110-121,160-177`) failing with `CredWriteW failed with code 1312`; CLI exits 2 where tests expect 0.
- Immediate cause: OS Credential Manager write failed. Root cause behind Win32 1312 (e.g. logon/session restrictions) is **ROOT CAUSE NOT YET PROVEN**. This is distinct from the sandbox HRESULT cluster.
- Category/impact/confidence: environment/credential integration; live provider onboarding with OS store blocked on this host; high for API result, low for underlying cause.

## F-07 — Integration plugin process cleanup assertion fails

- Test: `p03_a04_hung_child_tree_is_cleaned_up_without_success` (`tests/system/p03_integration_dispatch.rs:611`), full sweep.
- Observation: assertion `the plugin process is running` fails before the child-tree cleanup outcome is shown.
- Root cause: **ROOT CAUSE NOT YET PROVEN**; inspect plugin startup/handshake output and process state before attributing this to cleanup implementation or host restrictions.
- Category/impact/confidence: process/integration acceptance; plugin lifecycle reliability unproven; high for symptom, low for root cause.

## Acceptance not proven

- Live OpenRouter/provider request: no credential or external network test. This is **NOT PROVEN**, not a diagnosed provider failure.
- Real Edge/CDP and Windows UI automation: fixture-only trait implementations found. They are missing production backends, not runtime errors observed here.
- AppContainer isolation: denial/allowance tests were attempted but profile creation failed before child launch. No isolation PASS is claimed.
- Real screen/audio capture: encoder uses FFmpeg synthetic test inputs. This is a source-proven scope gap, not evidence that MP4 encoding fails.
- External app integration and packaging: no real app/installer acceptance executed.

## Source-level reliability risks

- `runtime/wind-runtime/src/control/handler.rs:94-103` ignores `recover_control_executions()` failure during host construction. Immediate effect: no queued workers spawn; root cause would depend on the recovery error and is not observed here.
- `runtime/wind-runtime/src/control/handler.rs:183-189,299-317` resolves an existing task's workspace from an in-memory map, falling back to host root after restart. It should use durable task/session workspace identity. Runtime impact is conditional on nondefault task roots and restart.
- `runtime/wind-runtime/src/control/execution.rs:249-276` ignores terminal commit results. A terminal persistence error could be hidden from the worker; no such error was induced in this audit.

Full regression failures, if any, are summarized in `test-summary.md`; unknown causes stay `ROOT CAUSE NOT YET PROVEN`.

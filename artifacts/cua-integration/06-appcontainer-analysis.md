# CUA-02 AppContainer analysis and conversion

## Before and after

Before: `SandboxService::evaluate_operation` inspected `SandboxCapabilities.appcontainer` directly and added `EnforcementMechanism::AppContainer` to `SandboxPlan`. The pipeline and launcher were already separate, but no alternate process isolation selector existed.

After: `SandboxService` asks an ordered `IsolationRouter` for a behavior-oriented `IsolationRequest`. `AppContainerBackend` wraps the existing host probe facts and returns the existing enforcement mechanism. `ToolRunContext`, `ProcessSandbox::AppContainer`, Windows ACL/profile setup and Job Object launch behavior are unchanged. The coding loop remains coupled only to its `ToolDispatch` port.

The router refuses requests for capabilities not offered by AppContainer, including disposable desktop environments. It tries the next compatible backend only after an unavailable probe or preparation failure. Policy denial stops routing. No compatible backend returns a typed `IsolationError`; preflight then fails closed. The selected mechanism is checked against the launcher-supported AppContainer variant before dispatch.

`prepare` in this first backend binds the enforcement plan; actual Windows profile/ACL preparation still occurs at process spawn. A Cua VM cannot be registered until an environment executor and cleanup owner are implemented.

## Real AppContainer result

`rtk cargo test -p wind-adapters --test windows_sandbox --locked` in the CUA worktree with the Windows user profile available: **6 passed, 1 ignored** (the ignored test is a child helper called by the concurrency test). This suite launches real AppContainer processes and covers workspace write, outside-workspace denial, read-only denial, network denial, token capability SIDs, fail-closed launch and concurrent profile reuse.

The same command under the restricted `codexsandboxoffline` tool account produced **1 passed, 5 failed, 1 ignored**. Profile creation returned `0x80070002`; the outbound network control was also unavailable. The account's SID differed from the interactive profile reported in the shell environment. The unrestricted result establishes implementation conformance on this host; the restricted result is an execution-environment limitation. No production AppContainer failure was fixed or hidden.

## Structured startup probe

`wind-platform::os::detect_sandbox_capabilities` now returns `AppContainerProbe` alongside the capability boolean. It collects Windows version, token user SID, session ID, `USERPROFILE`, profile path and hive-file presence, profile hive loaded state, read-only registration state of the product profile, temporary profile API result and cleanup result. Availability requires successful profile creation and cleanup plus an interactive session, existing profile path and loaded user hive. The probe runs once at composition startup; routing reads the captured facts and does not create/destroy profiles on each decision. The runtime logs only non-sensitive status fields and numeric API results, never the SID or profile path.

The Windows launcher still independently prepares the real product profile and workspace ACLs at spawn. A successful startup probe is therefore a prerequisite, not a promise that every later launch will succeed. Launcher failure remains fail closed.

After this change: `cargo check --workspace --locked` passed; `cargo test -p wind-platform --locked` passed 119 tests across 8 suites with Windows profile access; `cargo test -p wind-security --locked` passed 29 tests; and `cargo test -p wind-runtime --test g04_e2e --locked` passed 10 real runtime tests. The full workspace post-probe regression remains to run at the final regression gate.

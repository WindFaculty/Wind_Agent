# CUA-02 AppContainer analysis and conversion

## Before and after

Before: `SandboxService::evaluate_operation` inspected `SandboxCapabilities.appcontainer` directly and added `EnforcementMechanism::AppContainer` to `SandboxPlan`. The pipeline and launcher were already separate, but no alternate process isolation selector existed.

After: `SandboxService` asks an ordered `IsolationRouter` for a behavior-oriented `IsolationRequest`. `AppContainerBackend` wraps the existing host probe facts and returns the existing enforcement mechanism. `ToolRunContext`, `ProcessSandbox::AppContainer`, Windows ACL/profile setup and Job Object launch behavior are unchanged. The coding loop remains coupled only to its `ToolDispatch` port.

The router refuses requests for capabilities not offered by AppContainer, including disposable desktop environments. It tries the next compatible backend only after an unavailable probe or preparation failure. Policy denial stops routing. No compatible backend returns a typed `IsolationError`; preflight then fails closed. The selected mechanism is checked against the launcher-supported AppContainer variant before dispatch.

`prepare` in this first backend binds the enforcement plan; actual Windows profile/ACL preparation still occurs at process spawn. A Cua VM cannot be registered until an environment executor and cleanup owner are implemented.

## Real AppContainer result

`rtk cargo test -p wind-adapters --test windows_sandbox --locked` in the CUA worktree with the Windows user profile available: **6 passed, 1 ignored** (the ignored test is a child helper called by the concurrency test). This suite launches real AppContainer processes and covers workspace write, outside-workspace denial, read-only denial, network denial, token capability SIDs, fail-closed launch and concurrent profile reuse.

The same command under the restricted `codexsandboxoffline` tool account produced **1 passed, 5 failed, 1 ignored**. Profile creation returned `0x80070002`; the outbound network control was also unavailable. The account's SID differed from the interactive profile reported in the shell environment. The unrestricted result establishes implementation conformance on this host; the restricted result is an execution-environment limitation. No production AppContainer failure was fixed or hidden.

## Remaining probe work

`wind-platform::os::detect_sandbox_capabilities` currently creates/deletes a temporary AppContainer profile once at composition startup and returns a boolean. It does not return the requested structured token SID, session, profile and Windows API diagnostics. This remains open for CUA-02C. It should not perform profile creation on every routing decision.

# Computer Runtime map

## Coding and process isolation

`CodingLoop` calls its `ToolDispatch` port. The runtime composition in `runtime/wind-runtime/src/composition/tooling.rs` builds `ToolPipeline`, `SandboxService` and `ProcessManager`. The pipeline evaluates workspace scope, Wind policy and approval, then asks `SandboxService::preflight_operation` for an enforceable plan. The service turns the profile into a behavior-oriented `IsolationRequest` and calls the ordered `IsolationRouter` in `wind-security/src/sandbox/isolation.rs`.

Today the router's sole production candidate is `AppContainerBackend`. Its probe uses host facts collected once at composition startup by `wind-platform::os::detect_sandbox_capabilities`. The selected `EnforcementMechanism::AppContainer` is carried by `SandboxPlan` to `ToolRunContext::process_sandbox`, which creates `ProcessSandbox::AppContainer`. The Windows launcher prepares the profile and ACLs, creates a child in a Job Object and fails closed if OS setup fails. `ProcessManager` owns process tree lifetime. Approval and Wind policy remain outside the backend.

If AppContainer is unavailable, the default process request is unsupported before execution. The router may try a later compatible backend after an unavailable probe or preparation failure; none is registered yet. A policy denial stops selection. `FullAccess` requires explicit configuration, policy and task authority; it is not a router fallback. A future Cua VM cannot enter this path until it has a distinct environment/executor and verified cleanup boundary.

## Desktop and browser

`wind-integration-desktop/src/bridge.rs` owns desktop target identity (PID, generation, HWND, workspace) and the `DesktopBridge` mechanics port. `wind-integration-browser/src/backend.rs` owns frame/document scoped selectors and the `BrowserBackend` mechanics port. `wind-integration-sdk::IntegrationAdapter` is their common tool, effect and receipt surface. The shipped mechanics implementations are fixtures. Their tests do not prove real UI or Edge control.

The host's production integration composition is `runtime/wind-runtime/src/composition/integrations.rs`; it loads configured plugin processes and reports an absent backend as unavailable. A future Cua Driver adapter should sit behind the existing mechanics ports, with `wind-host` owning the pinned binary, managed policy ceiling, named pipe, sessions and shutdown. Cua protocol translation must preserve exact targets and typed refusal reasons. Browser mutations require exact endpoint and tab ownership; desktop actions require fresh window identity. The selected action path and fallback decision belong to WindAgent, followed by reobservation and verification.

## Adding a backend

For process isolation, implement `IsolationBackend` with a truthful capability probe, register it in the composition order, and add an executor mapping for its selected mechanism before permitting it in production. Test router semantics separately from real OS/VM enforcement. For desktop or browser, implement the existing mechanics port and wire it in the integration composition with explicit runtime ownership and real acceptance tests. Never infer real acceptance from fixture or router tests.

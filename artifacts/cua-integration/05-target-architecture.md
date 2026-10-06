# CUA-02: Target Computer Runtime design

This design follows the pinned source mapping in `04-wind-cua-mapping.md`. The CUA-02 isolation selection boundary is now implemented; the VM and Computer Use paths remain targets.

```mermaid
flowchart TD
  Task[Task intent] --> Policy[WindAgent policy and approval]
  Policy --> Exec[Execution capability router]
  Policy --> Use[Computer-use capability router]
  Exec --> AC[AppContainer backend]
  Exec --> VM[Cua Sandbox VM adapter, when proven]
  Exec --> Host[Explicit full-access host backend]
  Use --> Driver[Cua Driver sidecar adapter]
  Use --> Native[Wind native/fixture adapters]
  AC --> Verify[WindAgent verification]
  VM --> Verify
  Host --> Verify
  Driver --> Verify
  Native --> Verify
```

## Contracts and routing

`IsolationRequest` should express workspace scope, process and network isolation, persistence, desktop/browser need and artifact export. `IsolationBackend` should report behavioral capabilities, probe the host, prepare a bound environment and own cleanup. The resolver must select only a backend that satisfies every required capability. A failed AppContainer probe can proceed to a compatible VM backend; absence of all compatible backends returns typed unavailability. Explicit full access is a separate task authorization, never a fallback from failed isolation.

`ComputerUseBackend` should expose capability discovery, target discovery, observation and action execution. Targets carry app/process/window identity or browser process/window/tab/frame identity, along with session and observation revision. `ComputerAction` states background or foreground delivery explicitly; default background. The adapter converts Wind targets/actions to a pinned Cua Driver protocol and back. Browser CDP/API semantic actions are preferred when exact ownership is proven. Desktop UIA/MSAA semantic actions precede targeted pixel fallback. After a mutating action, Wind verification reobserves the exact target.

## Security and ownership

- The `wind-host` process owns policy, approval, sidecar configuration and lifecycle. A task worker receives only a bounded session/capability handle.
- Wind policy is authoritative. Cua managed policy is an immutable, narrower defense-in-depth ceiling. Driver policy does not isolate command execution.
- AppContainer remains the current Windows host process backend, preserving Job Object process-tree ownership.
- Cua Sandbox is a separate VM and guest service boundary. The adapter must mount only an explicit task workspace, disallow path traversal and verify artifact extraction. Destroy must verify VM/process/disk teardown and report typed cleanup failure; Cua SDK's best-effort `destroy` alone is insufficient.
- Browser preparation requires an isolated task profile or explicit user approval to use an existing profile. Exact PID/HWND/endpoint ownership is required for mutation. Cookies and profile contents are never copied into logs or artifacts.
- No compatible isolation backend means block the task. No automation backend means report a typed computer-use unavailability; do not silently send global input.

## Current-host consequence

AppContainer real tests pass when run with the user profile access required by Windows. They fail under the restricted `codexsandboxoffline` tool account with profile creation `0x80070002`; that runner cannot establish AppContainer acceptance. The Cua Windows VM path does not: no Hyper-V cmdlet on Home edition, no local QEMU executable, no Docker daemon, and default WSL distribution lacks bash. CUA-07 real fallback acceptance needs a provisioned Windows VM runtime/image.

## Reconciliation with current code (CUA-02A)

| Type or boundary | Equivalent already present? | Owner and level | Constructor, caller, lifecycle and policy |
| --- | --- | --- | --- |
| `IsolationRequest`, `IsolationCapabilities`, `IsolationError` | `SandboxProfile`, `SandboxCapabilities` and `SandboxError` covered profile policy but named AppContainer as the only process mechanism. | `wind-security::sandbox::isolation`, capability policy contract. | `SandboxService` constructs requests from validated profile/config; `IsolationRouter` consumes them. Wind policy remains in `ToolPipeline` and `SandboxService`. |
| `IsolationBackend`, `IsolationRouter` | No ordered capability selector existed. `SandboxService` preflight was the only resolver. | `wind-security::sandbox::isolation`, capability selection. | `SandboxService::new` constructs the ordered router with AppContainer first; composition can inject backends. The service owns router lifetime. Selection is before process launch; no backend owns a process here. |
| `AppContainerBackend` | Windows AppContainer launcher and probe existed in `wind-platform`; no backend wrapper existed. | Wrapper in `wind-security`; OS mechanics remain `wind-platform`. | `SandboxService` constructs it from host probe facts. It returns the existing `EnforcementMechanism::AppContainer`; `ToolRunContext` translates the plan to `ProcessSandbox::AppContainer`; `ProcessManager` and Windows launcher own child and Job Object lifecycle. |
| Computer Use contracts | `DesktopBridge`, `BrowserBackend`, `AppIdentity`, `Selector` already exist. | Keep desktop/browser integration crates; any shared runtime must compose their ports without losing identity. | Host composition must own future Driver sidecar and policy ceiling. Existing adapters currently own fixtures. |

The router currently accepts only an enforcement mechanism that the production launcher knows how to apply: AppContainer. A future Cua VM backend requires a separate environment/executor binding, workspace mapping and cleanup before it can be registered. This deliberate limit prevents a nominal VM selection from becoming an unrestricted host launch.

## Upgrade boundary

Pin Cua Driver executable/protocol and Sandbox SDK SHA/version. Keep all Cua-specific request/response translation, startup and compatibility checks in one adapter directory. An upgrade changes the adapter and its conformance tests, not the WindAgent task model or policy contracts.

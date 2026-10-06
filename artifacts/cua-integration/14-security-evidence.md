# CUA security evidence

- Isolation: the behavior-based router rejects incompatible capabilities and policy denials without unrestricted host execution; see `10-isolation-routing-evidence.md`.
- Driver protocol: exact pinned metadata versions and nonzero PID are required. Operations are allowlisted. A caller cannot override the bound session argument. Outer daemon rejection and inner tool `isError` are both failures.
- Local pipe: only a single `\\.\pipe\<name>` is accepted. Windows checks the pipe server PID against a nonzero host-supplied PID before sending each request and checks metadata PID. This is a boundary component; production host launch, Job ownership, ACL, cancellation and deadline management remain unwired.
- Desktop: exact PID/HWND matching and external generation/workspace proof are required before the translated UIA click. No title-only or foreground substitution exists.
- Secrets: the adapter does not log request bodies. Runtime AppContainer startup logging excludes SID and paths.

The Driver process and VM runtime are absent. No real Driver policy ceiling, process crash cleanup, browser profile isolation, or Cua Sandbox confinement has been accepted.

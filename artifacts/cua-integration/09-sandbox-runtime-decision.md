# CUA-07 Windows VM runtime decision

Pinned source: Cua `912a4550b72a770f3a21e1f3453961a9eca9de08`, chiefly `cua_sandbox/runtime/hyperv.py`, `qemu.py`, and `tests/integration/sandbox_sdk/test_windows_local_vm.py`. No real Cua VM was started in this continuation.

| Path | Windows Home | Setup and image | GPU, workspace, startup and cleanup evidence | Decision |
| --- | --- | --- | --- | --- |
| Hyper-V | Unsupported by the pinned module's stated Pro/Enterprise/Education requirement; `New-VM` absent here. | Windows image built from ISO and cached layered VHDX; guest Cua server and readiness polling. | Hardware accelerated by Hyper-V. Explicit session disk and VM teardown in source; real lifecycle acceptance still required. Workspace/artifact mapping needs WindAgent validation. | Preferred provisioning target on a separate supported Windows host because it has a direct Windows runtime and layered disk lifecycle in pinned source. |
| QEMU bare metal | Potential path on Home, but no QEMU executable or usable guest image is present here. | Requires QEMU, UEFI firmware, Windows guest image with Cua server and port forwarding. | Pinned source includes Windows guest launch and a conditional Windows integration test. Acceleration, GPU support, startup latency, workspace sharing and teardown reliability are unmeasured here. | Experimental alternative only after QEMU/image provisioning and real tests; no fallback claim now. |
| QEMU in Docker | Docker CLI exists, daemon is unavailable. | Pinned QEMU runtime delegates to Docker images and disk volume mapping. | Windows guest boot timeout defaults to 300 seconds in source. GPU and cleanup behavior on this host are unproven. | Not usable on this host. |
| QEMU through WSL2 | WSL2 exists, default `docker-desktop` distribution lacks the bash required by Cua's probe. | Requires a suitable Linux distribution with QEMU/KVM and Windows guest image. | KVM availability and nested virtualization are unproven. | Not usable on this host. |

The minimum proven route for real acceptance is a Windows Pro/Enterprise/Education machine with Hyper-V enabled, a permitted Windows ISO, a guest image/server, and workspace/guest network policy configured. Before production selection, test prepare, guest readiness, command execution, workspace confinement, artifact export, cancellation and verified VM/session-disk destruction. No measured p50/p95 or GPU claim is available yet.

The current `IsolationRouter` deliberately registers only the launcher-supported AppContainer backend. Registering a Cua VM requires a distinct execution environment and cleanup owner. A probe that merely notices Hyper-V or QEMU cannot justify selecting a VM before these are implemented.

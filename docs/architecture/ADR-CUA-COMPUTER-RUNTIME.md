# ADR: Computer Runtime capability boundary and Cua integration

Status: accepted for capability separation; CUA-02 selection implemented in part at WindAgent baseline `df83f940be90b21c2802b9df7e49e3885aa353f8`; Cua source `912a4550b72a770f3a21e1f3453961a9eca9de08`.

## Context

WindAgent's sandbox preflight currently binds required process isolation to AppContainer. Desktop and browser integrations define useful ports but ship fixture backends. Cua Driver implements Windows UIA/MSAA, native input, CDP browser ownership and a privileged runtime. Cua Sandbox implements VM lifecycle separately. These are distinct authorization, automation and isolation boundaries.

CUA-02 added a behavior-oriented `IsolationRequest`, backend probe and ordered router inside the existing `wind-security` sandbox service. The production selector currently contains only `AppContainerBackend`; process launch continues through the existing Windows launcher. This establishes a routing seam without claiming a usable VM environment or changing the working AppContainer mechanics.

## Decision

Keep WindAgent's task, policy, approval, verification and process ownership authoritative. Introduce behavioral isolation and computer-use contracts and route to compatible adapters. Keep AppContainer as a backend. Integrate Cua Driver through a pinned service/sidecar protocol behind a Wind adapter. Consider Cua Sandbox as an optional VM isolation backend only after real Windows host, guest image/server, workspace mapping and cleanup evidence exist.

## Options evaluated

| Option | Decision | Reason |
| --- | --- | --- |
| Vendor the Cua monorepo or copy Windows platform source | Reject | Large coupled surface, third-party provenance, upgrade cost and domain leakage. |
| Depend directly on `cua-driver-sdk` crate | Defer | The crate has `publish = false` at the pinned SHA and embeds privileged runtime into the importing process. |
| Pin Cua Driver sidecar and translate protocol | Select for computer use, pending packaging and real tests | Preserves Wind host ownership and keeps Cua behind one adapter. |
| Treat Driver permission policy as a sandbox | Reject | It authorizes computer actions; it does not constrain arbitrary filesystem/process execution. |
| Replace AppContainer with Cua Sandbox | Reject | AppContainer passes current real tests and remains useful. Cua VM support is host dependent. |
| Silently use unrestricted host process when AppContainer is unavailable | Reject | Violates fail-closed execution requirement. |

## Consequences and gates

The host must pin sidecar version/SHA, launch it with a managed policy ceiling, authenticate IPC peers, bind task sessions to targets and stop it reliably. Browser mutations require exact endpoint ownership and fresh frame/loader identity. Foreground input requires explicit action-level consent. A VM adapter needs independent cleanup verification because Cua Sandbox `destroy` can swallow failures.

The current Windows Home host lacks an available Cua VM path, so real isolation fallback acceptance is blocked by environment. No implementation may claim that gate from mocks. Cua root MIT notice is known; package and prior-art attribution review remains required before binary redistribution or source adaptation.

Rollback: disable the Cua adapter in host configuration and continue using existing AppContainer and fixture/native integrations where they satisfy task requirements. Never change a failed isolation request into unrestricted execution. Upgrade: advance the pinned Cua build in the adapter, rerun protocol conformance, Windows desktop/Edge acceptance and full Wind regression.

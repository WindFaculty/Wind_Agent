# WindAgent desktop runtime architecture

**Status:** normative P00 target contract. This document is the entry point for
the seven contracts linked below. It describes the architecture to implement;
it does not claim that every path is already wired or accepted.

## Authority and evidence

- Lộ trình cũ đã được gỡ để chuẩn bị xây lại; tài liệu này chỉ giữ contract của bản hiện tại.
- This file and its seven linked contracts are the source of truth for the
  target desktop/runtime boundaries and API semantics.
- The checked-out source describes what is implemented. The dated audit below
  records observed behavior at the P00 baseline; it does not override this
  target contract.
- Existing ADRs and the dated audit records remain historical design records
  unless a P00 contract explicitly adopts a rule from them. If they conflict
  with this P00 target, use this contract for P00–P21 work and update the stale
  record when its owning phase reaches it.

## Target request and effect paths

```text
User
  │
  ▼
Wind Desktop ── Mission API ──► Wind Host / Runtime
                                   │
                                   ├──► Router API ──► Provider adapter
                                   │
                                   └──► Agent
                                          │ typed request
                                          ▼
                                    Capability API
                                          ▼
                                    Policy Engine
                                       │       │
                                       │       └──► human approval surface
                                       ▼
                                  Execution Broker
                                       │
                                       ├── file / process / network
                                       ├── browser / computer
                                       └── recorder / integrations
                                          │
                                          ▼
                                    Physical adapters

Every policy decision and external effect ──► append-only Audit Event API
```

The desktop submits and observes missions. It does not own execution,
credentials, policy decisions, provider retries, or physical adapters. The
runtime composes the agent, capability, policy, broker, and router ports. Agent
code sees typed capability contracts only. Physical adapters are reached only
through the broker path, except read-only diagnostics that are explicitly
outside mission execution.

## Dependency rules

```text
Desktop ──► Mission API ──► Runtime ──► Capability API
                                           │
                                           ▼
                                         Policy
                                           │
                                           ▼
                                  Execution Broker
                                           │
                                           ▼
                                  Physical adapters
```

`Router API` is a separate model-service boundary composed by the runtime; it
does not grant tools to the agent. Adapters may implement capability and
broker ports, but capability/domain code must not import adapter or OS
implementation types.

The following direct paths are forbidden:

- Agent → filesystem adapter, Win32, browser process, arbitrary network client,
  policy storage, or audit storage.
- Renderer → runtime database, provider credentials, scheduler, or policy
  storage.
- Model-produced arguments → raw process launch, OS input, or adapter call.
- A policy decision → a side effect without broker dispatch and an audit
  receipt.

## Contract index

- [Mission API](mission-contract.md)
- [Capability API](capability-api.md)
- [Policy and security boundary](security-boundary.md)
- [Execution Broker and Audit Event API](execution-broker.md)
- [Router API](router-contract.md)
- [Computer Action API](computer-use.md)
- [Recorder API](recording.md)

## Current implementation at the P00 baseline

Baseline source: `df83f940be90b21c2802b9df7e49e3885aa353f8`.

The audit at
[`artifacts/current-state-audit/20260923-1525/FINAL_REPORT.md`](../../artifacts/current-state-audit/20260923-1525/FINAL_REPORT.md)
found a compiling Rust workspace, a named-pipe host, Tauri desktop, runtime,
coding loop, tool pipeline, in-process model gateway, and router service. It
also found these material gaps:

- The desktop's bare-goal path creates a task but does not accept execution.
- The default provider is scripted; no live provider request was made.
- The in-process gateway and standalone router can both own retry behavior.
- Browser and desktop backends found in the reviewed integration crates are
  fixtures; real Windows control is not proven.
- The recorder encodes synthetic test video and tone, not a real screen and
  system-audio source.
- AppContainer registration fails on the audited host. Process operations
  fail closed; successful OS isolation is not proven.

These are the starting conditions for P01 onward. They are not permissions to
weaken the target boundaries. In particular, broker policy is not an OS
sandbox; arbitrary native process execution remains disallowed.

## P00 gate record

The detailed regression counts and Windows environment are preserved in the
dated audit's `test-summary.md` and `FINAL_REPORT.md`. The completed P00 command
results are recorded here after the contracts are checked against the
workspace:

| Gate | Required evidence | P00 result |
|---|---|---|
| G1 | `rtk cargo check --workspace --locked` | PASS; 0 crates needed recompilation, locked workspace check finished successfully. |
| G2 | `rtk cargo test -p wind-architecture-tests --locked` | PASS; 16 tests passed across 9 reported suites. |
| G3 | Dated complete regression baseline recorded | `1713 passed, 41 failed, 9 ignored` across 210 targets; Cargo exit 101. This is the known starting baseline, not a passing suite. |
| G4 | Windows environment report | Recorded in the dated audit, §2; Windows NT 10.0.26200 x64, CPU/RAM/GPU details and measurement caveats included. |
| G5 | No regression beyond known baseline | PASS for the P00 delta: only architecture documentation/index text changed; Rust source, manifests, and runtime configuration are unchanged. The complete sweep was not rerun; its known 41 failures remain open. |

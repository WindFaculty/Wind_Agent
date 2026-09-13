# wind-tool-runtime

Tool runtime adapter/bridge (G04 → P06): the executable registry, the concrete
builtin tools and the single execution pipeline. Tool *semantics* are owned by
`core/tooling/wind-tooling`; process and Win32 mechanics are owned by
`platform/wind-platform`. No other crate may call a tool executor directly.

At P13 this crate becomes a pure compatibility re-export; today it is the
composition point where policy, approval, sandbox, the ledger, processes and
the concrete tools are wired into one path.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Authority order (validate → policy → approval → sandbox → dispatch) | `src/pipeline/mod.rs` |
| Dispatch entry / approval resume | `src/pipeline/mod.rs` |
| Authorized execution, receipt persistence | `src/pipeline/execution.rs` |
| Operation/attempt/policy ledger writes, CAS transitions | `src/pipeline/ledger.rs` |
| Crash reconciliation (`OUTCOME_UNKNOWN`, orphaned processes) | `src/pipeline/reconcile.rs` |
| Event append helper (same transaction as the state change) | `src/pipeline/events.rs` |
| Executable registry, tool trait, run context, output spill | `src/registry.rs` |
| Builtin tools (read/search/write/edit/patch/exec/stdin/status/git) | `src/tools/` |
| Capability error taxonomy + platform mapping | `src/error.rs` |
| Tool domain, validation, states, budgets | `core/tooling/wind-tooling/src/` |
| Process/Win32 mechanics | `platform/wind-platform/src/` |

## Ownership

- Only `pipeline::dispatch`/`resume_after_approval` call `Tool::execute`, and
  only after every authority step succeeded.
- Terminal events are appended only when the atomic CAS actually changed the
  operation row (`TransitionResult::changed`).
- Deny/ask never reach the executor; a sandbox that is unavailable converts an
  `ASK` into a denial.
- The adapter maps `PlatformError`/`ToolArgumentError` into `ToolError`; the
  wire-visible codes stay stable.

## Compatibility (P06)

- `wind_tool_runtime::{ProcessManager, ProcessSpec, ProcessSandbox, ...}` and
  the `windows_sandbox` module re-export `wind-platform`.
- `ToolOutcome`, `canonicalize_arguments` and the tool DTOs re-export
  `wind-tooling`.
- `ToolError` remains the adapter error type; `ToolPipeline` keeps its name and
  constructor signature.

## Test

```text
cargo test -p wind-tool-runtime            # pipeline, race/approval/sandbox acceptance
cargo test -p wind-tooling                 # semantics moved to core
cargo test -p wind-platform                # process mechanics
cargo test --workspace --all-features      # G04 behavior through wind-app
```

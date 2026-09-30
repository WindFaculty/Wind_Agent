# wind-tooling

Tool capability (Core V2, P06): the canonical tool vocabulary, call validation,
execution semantics (attempt budget, result normalization) and the durable
lifecycle with the transition contract.

The crate depends only on `wind-kernel`. It never imports SQLite, HTTP, Win32,
policy/approval/sandbox/workspace implementations or the executable tool
registry. Physical tools live in `infrastructure/adapters/wind-adapters/src/tools/`; process
mechanics live in `infrastructure/platform/wind-platform`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Tool descriptor (id, version, schemas, side-effect class) | `src/domain/tool.rs` |
| Timeout / output policy attached to a descriptor | `src/domain/tool.rs` |
| Tool operation identity + canonical arguments + SHA-256 | `src/domain/tool.rs` |
| Canonical tool call / call scope | `src/domain/tool_call.rs` |
| Tool execution context/receipt contract (P11) | `src/domain/tool_execution.rs` |
| Tool result, evidence, effect status, pre-normalized outcome | `src/domain/tool_result.rs` |
| Argument canonicalization + schema validation | `src/registry/validate.rs` |
| Supported JSON-schema keywords | `src/registry/schema.rs` |
| Attempt budget (retries per operation) | `src/execution/budget.rs` |
| Result size bound + artifact refs + durable tags | `src/execution/normalize_result.rs` |
| Operation / attempt state vocabulary | `src/lifecycle/tool_state.rs` |
| Transition contract (`TransitionResult`) + legal graph | `src/lifecycle/transition.rs` |
| Intent reconciliation regression | `tests/intent_reconciliation_tests.rs` |
| Actual tool implementations (read/write/exec/git) | `infrastructure/adapters/wind-adapters/src/tools/concrete/` |
| Authority pipeline (policy → approval → sandbox → receipt) | `infrastructure/adapters/wind-adapters/src/tools/pipeline/` |
| Process execution + Win32 mechanics | `infrastructure/platform/wind-platform/src/` |

## Ownership

- Argument canonicalization and hashing are decided here; adapters must not
  re-hash with a different rule.
- Only `changed == true` transitions may publish terminal events
  (`lifecycle::TransitionResult`).
- `Dispatching` is a hold state that may have produced a side effect; the
  crash path can only resolve it to `OutcomeUnknown`.
- The attempt budget is semantic: exceeding it refuses a retry, it is not a
  storage failure.
- Result data is bounded (`MAX_RESULT_DATA_BYTES`). An oversized payload keeps
  its **head and tail** with the middle elided (P1.3): the agent could not act
  on a payload it could not see any part of. Summaries and artifact refs still
  carry the full output.

## Compatibility

P13 removed `wind-contracts` and `wind-tool-runtime`; callers import
`wind_tooling::*` and `wind_adapters::tools::*` directly.

## Chạy test

```text
cargo test -p wind-tooling --locked         # domain, validation, lifecycle, normalization
cargo test -p wind-adapters               # pipeline, stale race, sandbox acceptance
cargo test --workspace --all-features     # behavior is exercised from wind-runtime (G04)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

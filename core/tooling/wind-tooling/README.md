# wind-tooling

Tool capability (Core V2, P06): the canonical tool vocabulary, call validation,
execution semantics (attempt budget, result normalization) and the durable
lifecycle with the transition contract.

The crate depends only on `wind-kernel`. It never imports SQLite, HTTP, Win32,
policy/approval/sandbox/workspace implementations or the executable tool
registry. Physical tools live in `crates/wind-tool-runtime/src/tools/`
(→ `adapters/tools` at P13); process mechanics live in
`platform/wind-platform`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Tool descriptor (id, version, schemas, side-effect class) | `src/domain/tool.rs` |
| Timeout / output policy attached to a descriptor | `src/domain/tool.rs` |
| Tool operation identity + canonical arguments + SHA-256 | `src/domain/tool.rs` |
| Canonical tool call / call scope | `src/domain/tool_call.rs` |
| Tool result, evidence, effect status, pre-normalized outcome | `src/domain/tool_result.rs` |
| Argument canonicalization + schema validation | `src/registry/validate.rs` |
| Supported JSON-schema keywords | `src/registry/schema.rs` |
| Attempt budget (retries per operation) | `src/execution/budget.rs` |
| Result size bound + artifact refs + durable tags | `src/execution/normalize_result.rs` |
| Operation / attempt state vocabulary | `src/lifecycle/tool_state.rs` |
| Transition contract (`TransitionResult`) + legal graph | `src/lifecycle/transition.rs` |
| Actual tool implementations (read/write/exec/git) | `crates/wind-tool-runtime/src/tools/` |
| Authority pipeline (policy → approval → sandbox → receipt) | `crates/wind-tool-runtime/src/pipeline/` |
| Process execution + Win32 mechanics | `platform/wind-platform/src/` |

## Ownership

- Argument canonicalization and hashing are decided here; adapters must not
  re-hash with a different rule.
- Only `changed == true` transitions may publish terminal events
  (`lifecycle::TransitionResult`).
- `Dispatching` is a hold state that may have produced a side effect; the
  crash path can only resolve it to `OutcomeUnknown`.
- The attempt budget is semantic: exceeding it refuses a retry, it is not a
  storage failure.
- Result data is bounded (`MAX_RESULT_DATA_BYTES`); oversized payloads stay
  behind summaries and artifact refs.

## Compatibility

`wind-contracts::{tool,dto}` and `wind-domain::state` re-export the moved
items explicitly (execution receipts moved here at P11); existing callers keep
their imports until P13 dissolves the bridge crate. `wind-tool-runtime` remains
the executable adapter.

## Test

```text
cargo test -p wind-tooling                # domain, validation, lifecycle, normalization
cargo test -p wind-tool-runtime           # pipeline, stale race, sandbox acceptance
cargo test --workspace --all-features     # behavior is exercised from wind-app (G04)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

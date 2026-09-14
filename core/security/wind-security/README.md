# wind-security

Security capability (Core V2, P09): deterministic policy decisions, exact-operation approval binding and sandbox preflight. This crate owns authority **semantics**; it never executes, never touches the filesystem and never contains Win32 code.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| ALLOW / ASK / DENY evaluation, rule precedence | `src/policy/engine.rs` |
| Policy rule/config shape, `tool_id` patterns | `src/policy/config.rs` |
| Policy config validation error | `src/policy/error.rs` |
| Approval request/decision lifecycle (create, decide, expire) | `src/approval/runtime.rs` |
| One-shot redemption inside the dispatch transaction (`vet_in_tx`) | `src/approval/runtime.rs` |
| Approval error taxonomy | `src/approval/error.rs` |
| Sandbox profile vocabulary (`read-only` → `full-access`) | `src/sandbox/profile.rs` |
| Enforceable plan / fail-closed preflight rules | `src/sandbox/preflight.rs` |
| Host capability model (job object / AppContainer flags) | `src/sandbox/capability.rs` |
| Win32 AppContainer probes and mechanics | `platform/wind-platform/src/os/` |
| Protected path authority (which files may never be written) | `core/workspace/wind-workspace/src/` |
| Tool pipeline that consumes these decisions | `crates/wind-tool-runtime/src/pipeline/` |

## Ownership

- The policy engine decides `ALLOW` / `ASK` / `DENY`; a `DENY` has no edge to an executor.
- An approval grants exactly one operation (identity + canonical arguments hash); redemption is one-shot and commits atomically with the dispatch marker.
- A sandbox profile is only *supported* when the OS mechanism that enforces it exists; unsupported profiles fail closed and never silently degrade.
- `SandboxCapabilities::from_host` maps raw platform probes into the enforceable set; `wind-platform` owns the probes.

## Not owned here

- Windows AppContainer setup/ACL mechanics and credential-store primitives (`platform/wind-platform`).
- Persistence rows/transactions for approvals (`crates/wind-storage`; P10 moves them behind a port).
- Tool execution and receipts (`core/tooling` + `crates/wind-tool-runtime`).
- The wire `ContractError` used by `PolicyDecision::validate` (`wind-protocol`).
- Policy/approval contracts are owned here since P11; `wind-contracts` only
  re-exports them until P13.

## Compatibility

`crates/wind-policy`, `crates/wind-approval` and `crates/wind-sandbox` are P09 compatibility bridges re-exporting this API explicitly; they are removed at P13. `wind-sandbox` no longer exposes `detect()` — composition roots inject `wind-platform` probes.

## Test

```text
cargo test -p wind-security               # policy + sandbox + approval (real SQLite)
cargo test -p wind-tool-runtime           # pipeline consumes these decisions end-to-end
cargo test --workspace --all-features     # full behavior (G04 invariants)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

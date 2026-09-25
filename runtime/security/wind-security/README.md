# wind-security

Security capability (Core V2, P09): deterministic policy decisions, exact-operation approval binding and sandbox preflight. This crate owns authority **semantics**; it never executes, never touches the filesystem and never contains Win32 code.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Resource grants + revalidation before an effect (WA04) | `src/grants/` |
| ALLOW / ASK / DENY evaluation, rule precedence | `src/policy/engine.rs` |
| Policy rule/config shape, `tool_id` patterns | `src/policy/config.rs` |
| Policy/approval wire contracts (P11) | `src/policy/contract.rs`, `src/approval/contract.rs` |
| Policy config validation error | `src/policy/error.rs` |
| Approval request/decision lifecycle (create, decide, expire) | `src/approval/runtime.rs` |
| Approval state machine | `src/approval/state.rs` |
| One-shot redemption inside the dispatch transaction (`vet_in_tx`) | `src/approval/runtime.rs` |
| Approval rows mapped by the `ApprovalStore` port | `src/approval/rows.rs` |
| Approval error taxonomy | `src/approval/error.rs` |
| Approval persistence port (implementation ở `wind-adapters`) | `src/ports/approval_store.rs` |
| Broker capability negotiation + `ALLOW`/`DENY` verdict | `src/broker/capability.rs` |
| Broker audit trail (what was asked, what was decided) | `src/broker/audit.rs` |
| File/network/process broker decisions | `src/broker/file.rs`, `src/broker/network.rs`, `src/broker/process.rs` |
| Broker error taxonomy | `src/broker/error.rs` |
| Sandbox profile vocabulary (`read-only` → `full-access`) | `src/sandbox/profile.rs` |
| Enforceable plan / fail-closed preflight rules | `src/sandbox/preflight.rs` |
| Host capability model (job object / AppContainer flags) | `src/sandbox/capability.rs` |
| Sandbox error taxonomy | `src/sandbox/error.rs` |
| Win32 AppContainer probes and mechanics | `infrastructure/platform/wind-platform/src/os/` |
| Protected path authority (which files may never be written) | `runtime/workspace/wind-workspace/src/` |
| Tool pipeline that consumes these decisions | `infrastructure/adapters/wind-adapters/src/tools/pipeline/` |

## Ownership

- The policy engine decides `ALLOW` / `ASK` / `DENY`; a `DENY` has no edge to an executor.
- An approval grants exactly one operation (identity + canonical arguments hash); redemption is one-shot and commits atomically with the dispatch marker.
- A sandbox profile is only *supported* when the OS mechanism that enforces it exists; unsupported profiles fail closed and never silently degrade.
- `SandboxCapabilities::from_host` maps raw platform probes into the enforceable set; `wind-platform` owns the probes.

## Not owned here

- Windows AppContainer setup/ACL mechanics and credential-store primitives (`infrastructure/platform/wind-platform`).
- Persistence transports for approvals: the `ApprovalStore` port is owned here (`src/ports/approval_store.rs`), rows in `src/approval/rows.rs`, implementation `SqliteApprovalStore` in `infrastructure/adapters/wind-adapters`.
- Tool execution and receipts (`runtime/execution` + `infrastructure/adapters/wind-adapters/src/tools`).
- The wire `ContractError` used by `PolicyDecision::validate` (`wind-protocol`).
- Policy/approval contracts are owned here since P11; the `wind-contracts`
  bridge was removed at P13.

## Compatibility

P13 removed the P09 bridges (`wind-policy`, `wind-approval`, `wind-sandbox`);
callers import `wind_security::*` directly. `wind-platform` owns the OS probes
and AppContainer mechanics injected into the sandbox preflight.

## Chạy test

```text
cargo test -p wind-security --locked         # policy + sandbox + broker unit tests
cargo test -p wind-adapters               # approval persistence (real SQLite)
cargo test --workspace --all-features     # full behavior (G04 invariants)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

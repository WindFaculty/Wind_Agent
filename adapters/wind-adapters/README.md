# wind-adapters

Adapters (Core V2, P10): persistence repositories for every capability.

Repositories own SQL and row mapping on top of `wind-platform::database`
mechanics (connection, single-writer transaction, read pool, migrations,
backup primitives). They never own business validity or transaction
boundaries: `Core decides validity, adapter guarantees atomicity`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Principal rows | `src/persistence/identity.rs` |
| Workspace rows | `src/persistence/workspace.rs` |
| Session rows / lifecycle CAS | `src/persistence/session/repository.rs` |
| Session snapshots | `src/persistence/session/snapshot.rs` |
| Turn rows / durable transcript messages | `src/persistence/agent/turn.rs` |
| Tasks / task attempts | `src/persistence/agent/task.rs` |
| Agents / agent runs | `src/persistence/agent/repository.rs` |
| Events: append + replay reads | `src/persistence/events/event.rs` |
| Command idempotency ledger | `src/persistence/events/idempotency.rs` |
| Model requests: dispatch / completion / terminal | `src/persistence/model/request.rs` |
| Model usage records + aggregates | `src/persistence/model/usage.rs` |
| Normalized model tool calls | `src/persistence/model/tool_call.rs` |
| Tool operations | `src/persistence/tooling/operation.rs` |
| Tool attempts | `src/persistence/tooling/attempt.rs` |
| Tool results | `src/persistence/tooling/result.rs` |
| File checkpoints | `src/persistence/tooling/checkpoint.rs` |
| Process registry (sandbox executor) | `src/persistence/tooling/process.rs` |
| Approval requests / decisions | `src/persistence/security/approval.rs` |
| Verification runs | `src/persistence/verification.rs` |
| Artifact metadata / orphan ledger | `src/persistence/artifacts.rs` |
| Backup / restore manifest + verification | `src/persistence/backup.rs` |
| Row decoding helpers | `src/persistence/rows.rs` |

## Compatibility

`crates/wind-storage` re-exports this crate (and `wind-platform::database`)
with explicit re-exports, so pre-P10 callers keep compiling; it is removed at
P13. Physical tools, provider clients, filesystem and secret adapters join
this crate at P13 (P06/P13 deferral for `wind-tool-runtime`,
`wind-providers`, `wind-secrets`, `wind-artifacts`).

## Test

```text
cargo test -p wind-storage            # repositories + DB mechanics through the bridge
cargo test -p wind-platform           # database/bootstrap/transaction mechanics
cargo test -p wind-architecture-tests # SQLite only under platform/adapters
```

# wind-adapters

Adapters (Core V2, P10; completed at P13): persistence repositories, provider
clients, tool runtime, filesystem/artifact store, secrets, and the agent /
messaging adapters.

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
| Session/approval/workspace persistence ports (impl) | `src/persistence/session/store.rs`, `src/persistence/security/approval.rs`, `src/persistence/workspace.rs` |
| Provider clients (OpenRouter, SSE, scripted) + response/tool-call normalization | `src/providers/` |
| Tool execution pipeline, artifact spill + concrete tools | `src/tools/` |
| Intelligence tools (symbols, call graph, tests, grep, batch reads) | `src/tools/concrete/{symbols,query,batch}.rs` |
| Verification tools + Auto/Ask/Manual planning | `src/tools/concrete/verify*.rs`, `src/agent/verification_targets.rs` |
| Closed-loop planner: plan + evidence + mutation gate (P21) | `src/agent/planner.rs` |
| Artifact store (filesystem) | `src/filesystem/` |
| Secret store adapter | `src/secrets/` |
| Agent runtime adapters (repository, context, events, model, sessions) | `src/agent/` |
| Code intelligence index (workspace scan, Tree-sitter Rust/Python, persistence) | `src/intelligence/` |
| Durable event store + command runtime | `src/messaging/` |

## Compatibility

P13 is the final layout: the bridges `wind-storage`, `wind-providers`,
`wind-tool-runtime`, `wind-artifacts` and `wind-secrets` no longer exist.
All callers import `wind_adapters::*` directly.

## Test

```text
cargo test -p wind-adapters           # persistence + providers + tools + artifacts + messaging
cargo test -p wind-adapters --test p21_closed_loop    # P21 planner -> pack closed loop
cargo test -p wind-adapters --test p21_acceptance     # P21 24-task internal acceptance
cargo test -p wind-adapters --test p21_mutation_gate  # P21 anti-hallucination gate
cargo test -p wind-platform           # database/bootstrap/transaction mechanics
cargo test -p wind-architecture-tests # SQLite only under platform/adapters
```

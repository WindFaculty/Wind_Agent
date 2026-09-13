# wind-session

Session capability (Core V2, P07): session lifecycle orchestration, startup
recovery of durable session state, history reads and derived snapshots.

The crate owns `create`/`start`/`pause`/`resume`/`complete`/`cancel`/`fork`/
`archive`, recovery-hold marking, event history and snapshot-backed projection
rebuild. The agent never owns session lifecycle; it reads session state through
its own `SessionReader` port (`core/agent/wind-agent/src/ports/session_reader.rs`).

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| `session create` (row + `session.created` event) | `src/lifecycle/create.rs` |
| Lifecycle command application (start/pause/resume/complete/cancel/archive) | `src/lifecycle/command.rs` |
| `session fork` (new id, lineage, source untouched) | `src/lifecycle/fork.rs` |
| Turn/task/agent fixture creation | `src/lifecycle/fixture.rs` |
| `RECOVERY_HOLD` marking for non-terminal turns | `src/lifecycle/hold.rs` |
| `session show` / `session list` / history / non-terminal scan | `src/lifecycle/query.rs` |
| Result/read models (`SessionMutation`, `SessionView`, ...) | `src/domain/view.rs` |
| Session state/command vocabulary (single import surface) | `src/domain/mod.rs` |
| Derived projection + snapshot payload/apply rules | `src/history/projection.rs` |
| Snapshot file create/validate, projection rebuild | `src/history/snapshot.rs` |
| Startup recovery coordinator (snapshot validate → rebuild → hold) | `src/recovery/coordinator.rs` |
| Error taxonomy + storage-rollback mapping | `src/error.rs` |
| Built-in tools / turn execution | `core/agent/wind-agent`, `core/tooling/wind-tooling` |
| SQLite rows/transactions used by lifecycle | `crates/wind-storage/src/repository.rs` (→ `adapters/persistence/session` P10) |
| Composition/startup wiring | `crates/wind-app/src/runtime.rs` (→ `runtime/wind-runtime` P12) |

## Ownership

- The service decides transitions (`domain::session_transition`); repositories
  only persist inside the caller's unit of work.
- `complete` is refused while a non-terminal turn exists; the check is a
  capability rule, not a storage constraint.
- A fork never mutates the source session and re-executes nothing.
- Snapshots are derived data: a corrupt/invalid snapshot is rejected, logged
  and rebuilt from authority; the authoritative tables are never replaced.
- Recovery never replays a tool, calls a model or runs a shell; it classifies
  durable state and marks unsafe in-flight turns `RECOVERY_HOLD` without
  resetting budgets/attempts.

## Compatibility

`crates/wind-session-runtime` is a P07 compatibility bridge re-exporting this
API explicitly; it is removed at P13. The definitions of `SessionState`,
`SessionMode`, `SessionCommand`, `SessionTransition` and `session_transition`
are still declared in `wind-domain`; P11 classifies their final owner and
`src/domain/mod.rs` is already the capability's single import surface.

## Test

```text
cargo test -p wind-session                # lifecycle + recovery (real SQLite)
cargo test -p wind-app                    # G02/G03/G04 integration through Runtime
cargo test --workspace --all-features     # full behavior (G04 invariants)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

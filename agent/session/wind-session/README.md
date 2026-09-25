# wind-session

Session capability (Core V2, P07): session lifecycle orchestration, startup
recovery of durable session state, history reads and derived snapshots.

The crate owns `create`/`start`/`pause`/`resume`/`complete`/`cancel`/`fork`/
`archive`, recovery-hold marking, event history and snapshot-backed projection
rebuild. The agent never owns session lifecycle; it reads session state through
its own `SessionReader` port (`agent/wind-agent/src/ports/session_reader.rs`).

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| `session create` (row + `session.created` event) | `src/lifecycle/create.rs` |
| Lifecycle command application (start/pause/resume/complete/cancel/archive) | `src/lifecycle/command.rs` |
| `session fork` (new id, lineage, source untouched) | `src/lifecycle/fork.rs` |
| Turn/task/agent fixture creation | `src/lifecycle/fixture.rs` |
| `RECOVERY_HOLD` marking for non-terminal turns | `src/lifecycle/hold.rs` |
| `session show` / `session list` / history / non-terminal scan | `src/lifecycle/query.rs` |
| Session state/command vocabulary (`SessionState`, `SessionCommand`, `SessionTransition`) | `src/domain/state.rs` |
| Result/read models (`SessionMutation`, `SessionView`, ...) | `src/domain/view.rs` |
| Re-export surface của domain (một import duy nhất) | `src/domain/mod.rs` |
| Storage rows the `SessionStore` port maps | `src/domain/rows.rs` |
| Derived projection + snapshot payload/apply rules | `src/history/projection.rs` |
| Snapshot file create/validate, projection rebuild | `src/history/snapshot.rs` |
| Startup recovery coordinator (snapshot validate → rebuild → hold) | `src/recovery/coordinator.rs` |
| Session/event persistence ports (declared here, implemented by adapters) | `src/ports/store.rs`, `src/ports/event_log.rs` |
| Error taxonomy + storage-rollback mapping | `src/error.rs` |
| Built-in tools / turn execution | `agent/wind-agent`, `runtime/execution/wind-tooling` |
| SQLite rows/transactions used by lifecycle | `infrastructure/adapters/wind-adapters/src/persistence/session/` (+ `infrastructure/adapters/wind-adapters/src/persistence/session/store.rs`) |
| Composition/startup wiring | `runtime/wind-runtime/src/composition/` |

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

P13 removed `wind-session-runtime` and `wind-domain`; callers import
`wind_session::*` directly. The definitions of `SessionState`, `SessionMode`,
`SessionCommand`, `SessionTransition` and `session_transition` now live in
`src/domain/state.rs`; persistence ports (`SessionStore`, `SessionEventLog`) and
rows live in `src/ports/` + `src/domain/rows.rs`, implemented by
`wind-adapters`.

## Chạy test

```text
cargo test -p wind-session --locked         # lifecycle + recovery unit tests
cargo test -p wind-adapters               # session lifecycle/recovery (real SQLite)
cargo test --workspace --all-features     # full behavior (G04 invariants)
cargo test -p wind-architecture-tests     # dependency direction, file size, boundaries
```

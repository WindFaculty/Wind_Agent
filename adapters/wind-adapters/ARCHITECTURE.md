# wind-adapters — architecture

## Authority

| Decision | Owner |
|---|---|
| Is `RUNNING → COMPLETED` valid for this turn? | `core/agent` (`TurnStateMachine`); the adapter only CAS-applies |
| Does the transaction commit or roll back? | caller via `Storage::commit` (single writer, `BEGIN IMMEDIATE`) |
| Which SQL statement maps which row? | `src/persistence/**` (this crate, the only place with schema knowledge) |
| When is a terminal event published? | capability/core decides `changed == true`; append happens in the same unit of work |
| What is a unique/foreign-key conflict? | SQLite; mapped to `StorageError::Constraint` |
| How is a backup made consistent? | `persistence/backup.rs` (`VACUUM INTO` + artifact hashes + manifest) |

The adapters never invent lifecycle transitions: guarded `UPDATE ... WHERE
state = ?` statements only protect a race the core already declared valid.
Business validity always comes from the capability's state machine.

## Invariants

1. **One SQL owner** — every statement lives in `persistence/**`; capability
   crates and `wind-app` never write SQL.
2. **No commit from a repository** — repositories take `&WriteTx` /
   `&ReadConn`; only the owner of the unit of work calls `Storage::commit`.
3. **Atomicity over validity** — adapters guarantee compare-and-set and
   durability; they never decide whether a transition is legal.
4. **Row decoding fails closed** — corrupt ids/states/timestamps become
   `StorageError::Corrupt`, never a defaulted row.
5. **Backup never lies** — a backup is refused unless database hash and every
   referenced artifact hash verify; restore refuses to overwrite an active
   database implicitly.
6. **No capability imports** — this crate depends on `wind-platform`,
   `wind-domain` and SQLite mechanics only; it never imports `wind-agent`,
   `wind-model`, `wind-session`, `wind-security` or `wind-workspace`.

## Dependency position

```text
core capabilities ──► ports (P04/P12 inversion)
        ▲
        │ implements (P13 target: adapters/persistence/<capability>)
adapters/wind-adapters ──► wind-platform::database ──► wind-kernel
        ▲
        │ explicit re-export (P10 bridge, removed P13)
crates/wind-storage
```

P10 status: the repositories are grouped by capability but the port
inversion (`SessionReader`, approval persistence, workspace rows) is still
pending. The agent already consumes `TurnRepository` through
`crates/wind-agent-runtime`; session/security/workspace ports require the
transaction-boundary abstraction that P12's composition root introduces.
Until then these crates keep their `wind-storage` dependency and the
migration is tracked in `docs/refactor/architecture-debt.md` §3.

## Compatibility

`wind-storage` is now a bridge only: `pub use wind_adapters::persistence::*`
replaced by explicit re-exports. All pre-P10 import paths
(`wind_storage::SessionRepository`, `wind_storage::backup::*`,
`wind_storage::migration::*`, ...) keep working until P13.

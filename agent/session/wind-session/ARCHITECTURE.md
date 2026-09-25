# wind-session — architecture

## Authority

Capability owner: `agent` → `wind-session` (một trong ba crate của
`agent/CAPABILITY.toml`). Nguồn: `agent/CAPABILITY.toml` — `owned_tables` gồm
`sessions`, `snapshots`, `events`, `command_idempotency`;
`owned_state_machines` gồm `session_lifecycle`, `recovery_hold`.

| Decision | Owner |
|---|---|
| Is a lifecycle command legal from the current state? | `domain::session_transition` (capability vocabulary in `domain/state.rs`) |
| May a session be completed with open turns? | `lifecycle/command.rs` |
| Does a fork create lineage and leave the source untouched? | `lifecycle/fork.rs` |
| Which turns are put on `RECOVERY_HOLD` after restart? | `recovery/coordinator.rs` + `lifecycle/hold.rs` |
| Is a snapshot valid for restoration? | `history/snapshot.rs::validate` |
| How is a projection rebuilt from authority + events? | `history/snapshot.rs::projection`, `history/projection.rs` |
| Does the row update commit atomically with its event? | `wind-adapters` transaction (caller's unit of work) |
| Is an event delivered after the commit? | composition root (`wind-runtime`) |

Core decides validity; the repository guarantees atomicity. The service never
publishes events itself: it appends inside the transaction and the caller
publishes the committed envelope.

## Invariants

1. **One durable event per accepted mutation** — create/command/fork append
   their event inside the same transaction that mutates the row; a rejected
   transition persists nothing.
2. **Terminal states are terminal** — `SESSION_TERMINAL` rejects any command on
   `COMPLETED`/`CANCELLED`/`FAILED`; archiving only stamps `archived_at`.
3. **Fork is side-effect free** — the source row is never touched and no
   historical event is replayed.
4. **Snapshots are derived, not authority** — version/checksum/metadata are
   verified on load; a rejected snapshot forces a rebuild from the authoritative
   tables + event replay.
5. **Recovery preserves budgets** — `RECOVERY_HOLD` is a phase change only;
   task/attempt/budget state is never reset, and a repeated pass is a no-op.
6. **Agent reads through its own port** — the agent capability never imports
   this crate; it consumes `SessionReader` implemented by the adapter
   (`infrastructure/adapters/wind-adapters/src/agent/sessions.rs`).

## Dependency position

```text
agent/wind-session
        │ depends on
        ▼
wind-kernel + wind-protocol + wind-platform (database mechanics)
                         (ports::SessionStore, ports::SessionEventLog)

adapter:   wind-adapters ──implements──► SqliteSessionStore / EventStore
consumer:  runtime/wind-runtime ──composes──► wind-session
```

P13 completed the port inversion (`ports/` + `domain/rows.rs` live here;
implementations in `wind-adapters`) and removed the `wind-session-runtime` /
`wind-domain` / `wind-storage` / `wind-event-runtime` bridges. Runtime keeps
only composition/orchestration and merges recovery counters into one startup
summary.

## Deferred to later phases

- Semantic compaction / advanced memory are explicitly out of scope (P07 plan).

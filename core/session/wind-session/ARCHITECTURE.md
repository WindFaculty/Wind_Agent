# wind-session — architecture

## Authority

| Decision | Owner |
|---|---|
| Is a lifecycle command legal from the current state? | `domain::session_transition` (wind-domain vocabulary, session surface) |
| May a session be completed with open turns? | `lifecycle/command.rs` |
| Does a fork create lineage and leave the source untouched? | `lifecycle/fork.rs` |
| Which turns are put on `RECOVERY_HOLD` after restart? | `recovery/coordinator.rs` + `lifecycle/hold.rs` |
| Is a snapshot valid for restoration? | `history/snapshot.rs::validate` |
| How is a projection rebuilt from authority + events? | `history/snapshot.rs::projection`, `history/projection.rs` |
| Does the row update commit atomically with its event? | `wind-storage` transaction (caller's unit of work) |
| Is an event delivered after the commit? | composition root (`wind-app` today) |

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
   (`crates/wind-agent-runtime/src/adapters/sessions.rs`).

## Dependency position

```text
core/session/wind-session
        │ depends on
        ▼
wind-domain + wind-kernel + wind-protocol (vocabulary/wire envelopes)
wind-storage + wind-event-runtime (persistence primitives, until P10 inversion)

bridge:    wind-session-runtime ──re-exports──► wind-session (removed P13)
consumer:  wind-app ──composes──► wind-session (also bridges via Runtime facade)
```

`wind-app` keeps only composition/orchestration: it runs the artifact recovery
scan, delegates session recovery to `wind-session`, and merges both counters
into one startup summary. Session recovery logic does not live there anymore.

## Deferred to later phases

- `ports/` for session persistence inversion (repository/event store behind
  capability ports) belongs to P10; no dummy interfaces are declared before the
  dependency actually needs inverting.
- Semantic compaction / advanced memory are explicitly out of scope (P07 plan).

# memory — sourced memory

Run evidence, lessons and scoped retrieval. Memory is reference data: it is
never a system instruction and never replaces the source of truth.

See `ARCHITECTURE.md` for authority and invariants, and
`agent/memory/CAPABILITY.toml` for the API, data owner and dependencies.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | GO TO |
|---|---|
| Capture spec/evidence/receipts after a run | `src/collection/mod.rs` |
| Redaction and classification | `src/collection/privacy.rs` |
| Learning budget / bounded analysis queue | `src/collection/queue.rs` |
| Artifact retention holds | `src/collection/retention.rs` |
| Lesson fields, status, lifecycle | `src/lessons/mod.rs` |
| Scoped retrieval / freshness checks | `src/retrieval/mod.rs` |
| Invalidation / revoke / cache refs | `src/invalidation/mod.rs` |
| Error taxonomy của crate | `src/error.rs` |
| Acceptance gates WA08-T01/T03/T06 | `tests/system/memory_skills/gates.rs` |

## Chạy test

```text
cargo test -p wind-memory --locked
```

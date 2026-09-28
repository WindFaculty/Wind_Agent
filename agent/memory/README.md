# memory — sourced memory

Run evidence, lessons and scoped retrieval. Memory is reference data: it is
never a system instruction and never replaces the source of truth.

> **Chưa nối vào turn path.** `grep -rn "wind_memory" agent/wind-agent/src
> agent/context/wind-context/src` → 0 hit. Crate này có unit test và hai file test
> hệ thống (`tests/system/memory_skills/gates.rs`,
> `tests/system/wp12_evolution_memory.rs`), nhưng không có production call site
> nào gọi `retrieve()`. Chi tiết và bằng chứng: `ARCHITECTURE.md`
> § "Trạng thái wiring".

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
cargo test -p wind-runtime --features system-gates --test memory_skills_gates --locked
```

Lệnh thứ hai **bắt buộc** phải có `--features system-gates`: mọi `[[test]]` của
`wind-runtime` đều mang `required-features = ["system-gates"]`, nên thiếu nó
cargo báo lỗi `target requires the features` chứ không chạy.

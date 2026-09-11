# G02 evidence

Bộ evidence cho **G02 — Durable Runtime**. Chạy lại toàn bộ:

```powershell
cargo test --workspace --locked --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
pwsh -NoProfile -File scripts/g02-demo.ps1
```

| File | Nội dung |
|---|---|
| `run.json` | tổng hợp: môi trường, commit, 184 test pass/0 fail, kết quả demo |
| `test-run.txt` | toàn bộ output `cargo test --workspace --locked --all-features` |
| `demo.json` | kết quả 20 bước demo G02 §36 (30 assertion) |
| `demo-run.txt` | log chi tiết demo |

## Map claim → test

| Invariant / gate | Test |
|---|---|
| Storage bootstrap, WAL/FK/busy_timeout, bounded writer, ownership | `crates/wind-storage/tests/sqlite_bootstrap.rs` |
| Migration fresh + fixture v1 → head + checksum + constraint | `crates/wind-storage/tests/migrations.rs` |
| Transaction rollback/busy/timeout, reader isolation | `crates/wind-storage/tests/transactions.rs` |
| Session lifecycle đầy đủ, invalid transition, restart PAUSED | `crates/wind-app/tests/durable_runtime.rs` |
| Idempotency same/different payload, retry sau restart, concurrent | `crates/wind-app/tests/durable_runtime.rs` |
| Event sequence monotonic, parallel append, cursor replay, slow subscriber | `crates/wind-event-runtime/tests/event_sequence.rs` |
| Artifact atomic write/hash/active-finalize protection/orphan ledger | `crates/wind-artifacts/tests/atomic_write.rs` |
| Snapshot valid/corrupt/rebuild projection | `crates/wind-app/tests/durable_runtime.rs` |
| Crash A1–A4 (transaction), B1–B3 (artifact), single writer | `apps/cli/tests/crash_recovery.rs` |
| Backup/restore, restored DB mở + history | `crates/wind-app/tests/durable_runtime.rs`, `apps/cli/tests/session_cli.rs` |
| CLI lifecycle/history/artifact/backup/doctor | `apps/cli/tests/session_cli.rs` |
| Python/provider không tham gia | toàn bộ suite chạy không cần Python/credentials |

Crash injection dùng binary `wind-crash-helper` (test tooling) đặt `WIND_FAULT_POINT` rồi `process::abort()` tại biên:
`before_begin`, `after_mutation`, `after_event`, `after_commit`, `after_artifact_temp`,
`after_artifact_write`, `after_artifact_rename`.

Điều kiện G02 chưa đạt (không thuộc G02): power-loss thực tế chỉ cover bởi profile
`storage.durability="full"`; TOCTOU/junction và external-effect reconciliation thuộc G03/G04.

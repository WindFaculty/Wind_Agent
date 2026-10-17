# Storage (G02)

Trạng thái: triển khai G02, schema đã mở rộng tới migration `0010`. Nguồn quyết định: [ADR-004](../adr/ADR-004-sqlite-durability-and-writer.md), [ADR-012](../adr/ADR-012-schema-and-migration-lifecycle.md), [storage model](../04-storage-model.md).

Crate sở hữu: DB mechanics thuộc `infrastructure/platform/wind-platform/src/database`
(bootstrap, transaction, reader, migration, ownership, paths, `Storage` handle)
và repository thuộc `infrastructure/adapters/wind-adapters/src/persistence` (theo capability).
Không còn crate compatibility bridge (`wind-storage` đã bị xoá cùng
`wind-domain`/`wind-contracts`/`wind-app`; xem `shim-registry.md`). Không crate nào
khác viết SQL; repository là nơi duy nhất biết schema (ADR-012 §7).

## 1. Layout

```text
<workspace>/.wind/            (runtime root, resolve từ config sau khi workspace đã resolve)
├── state/wind.db             SQLite authority
├── artifacts/                payload đã finalize
├── snapshots/sessions/       snapshot dẫn xuất (JSON + checksum)
├── backups/                  backup có manifest
├── tmp/                      temp + inflight marker
├── quarantine/               file final mồ côi (không xóa cứng)
└── runtime/              `writer.lock.db` — ownership lock (SQLite EXCLUSIVE)
```

`StoragePaths::resolve` là thao tác path thuần; `ensure()` tạo layout và fail closed nếu vị trí là file/không tạo được (read-only).

## 2. Connection model

* Một writer logic/storage root: `WriterHandle` chạy thread riêng, queue bounded (`queue.writer_queue_size`, mặc định 1024), enqueue hết hạn trả `WriterUnavailable` (retryable), không ghi một phần.
* Nhiều read connection: `ReadPool` (read-only, WAL) cho phép reader đồng thời; reader chỉ thấy dữ liệu đã commit.
* `BEGIN IMMEDIATE` cho mọi unit of work; transaction ngắn — không giữ qua model/tool/approval/network/user (G02 §3.3). Repository không tự commit.
* `Storage::commit(closure)` chạy `BEGIN IMMEDIATE → closure → COMMIT`; lỗi closure → `ROLLBACK`.

## 3. Pragma đã kiểm chứng

Mọi writer connection verify sau khi set (G02-01 test):

```text
journal_mode = WAL        (verify == wal)
foreign_keys = ON         (verify == 1)
busy_timeout = storage.busy_timeout_ms (mặc định 5000)
synchronous  = NORMAL|FULL theo storage.durability (ADR-004)
```

`PRAGMA integrity_check` chạy lúc bootstrap; kết quả khác `ok` → startup fail closed (`StorageError::Corrupt`).

## 4. Ownership

`OwnershipLock` mở file `writer.lock.db` trong thư mục `runtime/`, set `locking_mode=EXCLUSIVE`, ghi owner record (pid, started_at, generation) và giữ connection suốt vòng đời process. Runtime thứ hai nhận `StorageError::Busy`. Process crash → OS đóng handle → lock tự nhả; không takeover dựa trên timeout/PID file cũ.

## 5. Schema authority

Migration `0001`–`0002` tạo nền session/storage/event/recovery như bảng dưới. Các
migration `0003`–`0010` mở rộng schema theo từng capability (model gateway, tool
runtime, working set, delegation, control execution, integration dispatch); bảng
`owned_tables` hiện hành nằm trong `docs/architecture/capability-catalog.json`
(nguồn chuẩn, sinh từ các file CAPABILITY.toml — ví dụ
`infrastructure/adapters/CAPABILITY.toml`).

| Bảng | Nội dung | Constraint chính |
|---|---|---|
| `schema_versions` | version, name, checksum, applied_at | PK(version); checksum bất biến |
| `principals` | principal + kind | PK |
| `workspaces` | canonical root duy nhất | UNIQUE(canonical_root), FK principal |
| `sessions` | state, revision, mode, lineage, archived_at | CHECK state, FK principal/workspace/self(fork) |
| `turns` | ordinal, state, execution_phase, lease_owner | UNIQUE(session_id, ordinal); partial UNIQUE một non-terminal turn/session |
| `events` | envelope + sequence theo session | UNIQUE(session_id, sequence), FK session, append-only |
| `command_idempotency` | scope, key, payload_hash, receipt | PK(scope, idempotency_key) |
| `tasks`, `task_attempts` | durable state model G03+ | FK, UNIQUE(task_id, attempt_number) |
| `agents`, `agent_runs` | actor/run state model G03+ | FK |
| `artifacts` | metadata + hash + size + provenance | UNIQUE(storage_key), FK session/turn |
| `artifact_orphans` | ledger orphan (first_seen/resolved) | PK(rel_path) |
| `snapshots` | snapshot dẫn xuất + cursor + checksum | UNIQUE(session_id, event_cursor) |

Migration runner (`migration::migrate`):

* embed `migrations/sqlite/NNNN_*.sql` (nguồn duy nhất, ADR-012 §3.1);
* verify checksum của mọi migration đã áp dụng — lệch → startup dừng;
* version lạ/không biết → `Corrupt`; mỗi migration một transaction; chạy lần hai no-op;
* hỗ trợ target version để dựng fixture phiên bản cũ (test nâng cấp).

## 6. Repository layer

`PrincipalRepository`, `WorkspaceRepository`, `SessionRepository`, `TurnRepository`, `TaskRepository`, `TaskAttemptRepository`, `AgentRepository`, `AgentRunRepository`, `EventRepository`, `CommandIdempotencyRepository`, `ArtifactRepository`, `ArtifactOrphanRepository`, `SnapshotRepository`.

Mutation nhận `&WriteTx`, đọc nhận `&ReadConn` (đọc trong transaction qua `tx.as_read()`). Row types giữ ID typed; state parse sai → `Corrupt`, không đoán.

## 7. Backup/restore tối thiểu

* `backup::create_backup`: `VACUUM INTO backups/<id>/state/wind.db` (bao gồm commit trong WAL) + copy mọi file artifact theo metadata + verify hash + `backups/<id>/manifest.json` (db sha256/size, artifact hash/size).
* `backup::inspect_backup`: verify manifest, database và artifact hash; backup hỏng bị từ chối.
* `backup::restore_backup`: chỉ restore vào root riêng, từ chối ghi đè mặc định; validate integrity/schema sau restore; metadata không resolve → `Corrupt`.

## 8. Observability

Structured log: `migration.applied`, `storage.opened`, `transaction.completed` (outcome/duration_ms), `writer_queue.enqueued` (depth), `backup.created/restored`. Metrics point: `Storage::queue_depth()`, `writer_committed()`, `writer_failed()`, `BootstrapReport`.

## 9. Known limitations (G02)

* Chỉ một writer process/storage root; lease/fencing đa worker là G07.
* Power-loss chỉ được bảo đảm bởi profile `storage.durability = "full"`; mặc định `normal` an toàn process crash.
* Rename artifact khác volume bị từ chối (không atomic).
* Chưa có retention/GC cho backup và quarantine (chính sách G13).

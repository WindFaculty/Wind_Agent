# Storage Model

## 1. Layout

```text
<workspace>/.wind/                        StoragePaths::DEFAULT_RUNTIME_DIR
│
├── state/
│   └── wind.db                           SQLite (WAL) + wind.db-wal / wind.db-shm
├── runtime/
│   └── writer.lock.db                    single-writer ownership lock
├── artifacts/                            filesystem-authoritative bytes
├── snapshots/                            derived state
├── backups/
├── intelligence/                         code-intelligence index (local)
├── tmp/                                  atomic-write staging
└── quarantine/                           recovery quarantine
```

Nguồn: `infrastructure/platform/wind-platform/src/database/paths.rs`
(`StoragePaths`). Root chỉ được derive từ workspace **đã resolve**; `cwd` ngẫu nhiên
không bao giờ thành authority. `StoragePaths::ensure()` tạo layout idempotent và
fail closed khi vị trí không dùng được.

## 2. Schema authority: 13 forward-only migration

`migrations/sqlite/0001_initial.sql` … `migrations/sqlite/0013_delegation_attempt_reason.sql`,
embed lúc build qua
`infrastructure/platform/wind-platform/src/database/migration.rs` (`MIGRATIONS`).
Migration đã release là bất biến: checksum (chuẩn hoá LF) lệch thì startup dừng,
không tự sửa lịch sử. Mỗi migration chạy trong transaction `BEGIN IMMEDIATE` riêng
và ghi vào bảng `schema_versions` (version, name, checksum, applied_at).

> Cạm bẫt checksum: `migrate()` re-hash **mọi** dòng đã apply so với tập embed
> được. Một file `.sql` có trong `migrations/sqlite/` mà không khai trong
> `MIGRATIONS` thì ở lần `migrate()` kế tiếp nó không phải "chưa apply" — nó là
> dòng `schema_versions` không có trong tập embed, nên `migrate()` trả
> `StorageError::Corrupt` và **dừng startup**. Đăng ký file và mảng là một việc.

| # | File | Nhóm bảng |
|---|---|---|
| 1 | `migrations/sqlite/0001_initial.sql` | `principals`, `workspaces`, `sessions`, `turns`, `events`, `command_idempotency` |
| 2 | `migrations/sqlite/0002_task_agent_artifact_snapshot.sql` | `tasks`, `task_attempts`, `agents`, `agent_runs`, `artifacts`, `artifact_orphans`, `snapshots` |
| 3 | `migrations/sqlite/0003_model_gateway.sql` | `model_requests`, `model_usage`, `turn_messages`, `model_tool_calls` |
| 4 | `migrations/sqlite/0004_tool_runtime.sql` | `tool_operations`, `tool_attempts`, `tool_results`, `approval_requests`, `approval_decisions`, `verification_runs`, `file_checkpoints`, `process_registry` |
| 5 | `migrations/sqlite/0005_working_set.sql` | `working_sets` |
| 6 | `migrations/sqlite/0006_delegation.sql` | `task_specs`, `task_edges`, `task_assignments`, `worker_results`, `budget_reservations`, `resource_leases`, `resource_grants` |
| 7 | `migrations/sqlite/0007_control_execution.sql` | `control_executions` |
| 8 | `migrations/sqlite/0008_control_execution_lifecycle.sql` | `ALTER TABLE control_executions` thêm `cancel_requested_at`, `reconciled_at`, `reconcile_json` |
| 9 | `migrations/sqlite/0009_integration_dispatch.sql` | `integration_operations`, `integration_receipts` |
| 10 | `migrations/sqlite/0010_control_execution_waiting_approval.sql` | Rebuild `control_executions` để thêm `WAITING_APPROVAL`: `RENAME` bảng cũ → `CREATE TABLE` với `CHECK` mới → `INSERT…SELECT` toàn bộ dữ liệu → `DROP` bảng cũ → tạo lại 3 index. Không phải `ALTER`, vì SQLite không `ALTER` được ràng buộc `CHECK` (`0010:1,3,32,47,49-54`) |
| 11 | `migrations/sqlite/0011_delegation_writer.sql` | `ALTER TABLE tasks` thêm `dispatch_at_ms`; `ALTER TABLE task_assignments` thêm `lease_expires_at_ms`; 3 index partial cho scheduler (`tasks_ready_idx`, `tasks_ready_due_idx`, `task_assignments_lease_idx`); `CREATE TABLE task_event_inbox`, `task_event_inbox` và `task_attempt_history`. Cột TEXT `lease_expires_at` có sẵn từ 0006 **không** dùng để so sánh thứ tự: `to_rfc3339_utc` bỏ số 0 thập phân cuối, nên `'…:00Z' > '…:00.5Z'` như hai chuỗi trong khi ngược lại về thời điểm (`0011:69-83`) |
| 12 | `migrations/sqlite/0012_delegation_inbox_epoch.sql` | `ALTER TABLE task_event_inbox` thêm `scheduler_epoch`; `CREATE INDEX task_event_inbox_backlog_idx` partial `(seq) WHERE consumed_at_ms IS NULL`. Cột này **không suy diễn được** (`0012:1-27`): epoch là hằng số theo incarnation mà writer đó chạy, còn giá trị derive (`1 + MAX(generation)`) tăng *trong* cùng một incarnation, nên derive sẽ từ chối lần dispatch thứ 5 của một scheduler hoàn toàn khỏe. `NULL` = dòng ghi trước khi có cột, và driver từ chối nó thay vì đoán |
| 13 | `migrations/sqlite/0013_delegation_attempt_reason.sql` | `ALTER TABLE task_attempt_history` thêm `reason TEXT` (nullable, không `DEFAULT`, không `CHECK`). Thao tác metadata-only: SQLite không viết lại bảng, dòng cũ đọc ra `NULL`, FK vẫn còn. `NULL` là giá trị hạng nhất = **"không ghi lý do"**, tuyệt đối không phải một lý do tên `"unknown"` — `COALESCE(reason, 'unknown')` bịa ra nguyên nhân mà dòng không có |

### 2.1 `task_attempt_history.reason` — vì sao NULL là hạng nhất

`from_state`/`to_state` nói hết mọi kết cục bình thường. Đúng **một** lý do không
phải một cặp state: `interrupted_by_restart` — dòng attempt còn mở lúc process
dừng, nên không có transition nào, không có ai quyết định, và không có state nào
nói ra lý do. Recovery ghi cặp tổng hợp `INTERRUPTED -> FAILED` để dòng có
đúng hình dạng như mọi dòng khác, còn lý do thật trước đây chỉ tới được một field
`tracing::warn!` (`delegation/recovery.rs`). **Một dòng log không phải audit
trail** — nó xoay vòng, không query được, và không nằm cùng transaction với dòng
nó giải thích. Sau 0013, lý do là một cột, ghi trong cùng transaction với dòng
(`DelegationRecovery::recover` → `AttemptHistoryRow.reason`).

Không `CHECK` vì tập lý do là text tự do do code đóng attempt viết, đúng như
`from_state`/`to_state` — vocabulary thuộc Rust (`AttemptState::as_str`), không
thuộc SQL.

Nếu một câu query cần gộp về một nhóm, hãy đặt tên nhóm theo đúng cái nó là:
"dòng ghi trước 0013" hoặc "không có lý do riêng", không phải `"unknown"`.

### 2.2 `task_assignments.lease_expires_at_ms` là hạn chót dispatch, không phải tín hiệu còn sống

Cột này được ghi **một lần** lúc dispatch và không bao giờ được gia hạn. Worker
renew lease một tiếng không làm con số này nhích. **Không câu query nào trong cây
so nó với "hiện tại"**: authority về "lease còn giữ không" là `LeaseTable` in-memory
cộng CAS generation/epoch trong `DelegationWriter::advance_state`, vốn tự nó đã
durable (`task_assignments.state`, `UNIQUE(task_id, generation)`).

Hệ quả mà operator phải hiểu: một task khỏe chạy dài gấp 10 lần TTL sẽ hiện
`lease_expires_at_ms` nằm xa trong quá khứ, và điều đó **đúng**, không phải rò
rỉ. Bất kỳ reaper tương lai nào đọc cột này như tín hiệu còn sống sẽ fence cả
worker còn sống.

`task_assignments_lease_idx` (`0011:154-156`) là index dành cho cột này và hiện
**không có câu query production nào** dùng tới — chỉ một test migration khẳng
định một sweep "phải là index scan" mà không code nào phát ra. Index không bị
drop (0011 đã release, ADR-012), nhưng **index không phải bằng chứng rằng reaper
tồn tại**.

Tương tự: `task_event_inbox_unconsumed_idx` (`0011:213-215`) không còn câu query
Rust nào đứng sau (per-task `unconsumed` đã bị bỏ; production chỉ có drain toàn
bộ backlog qua `task_event_inbox_backlog_idx`).

Ngoài migration, `schema_versions` được tạo bởi runner và `writer.lock.db` là
lock ownership, không nằm trong SQL migration.

Quy tắc quan trọng viết ngay trong migration: `turns_one_nonterminal_idx` —
mỗi session có **tối đa một** turn không terminal (`CREATED`/`RUNNING`).

Bảng `owned_tables` theo capability: `docs/architecture/capability-catalog.json`
(đọc để biết ai được quyền ghi bảng nào).

## 3. SQLite concurrency

```text
open_writer (infrastructure/platform/wind-platform/src/database/connection.rs)
  ├── journal_mode = WAL        (verify, fail nếu không phải WAL)
  ├── foreign_keys = ON         (verify)
  ├── synchronous  = NORMAL | FULL   (Durability::Normal | Durability::Full)
  └── busy_timeout = ConnectionSettings::busy_timeout_ms
```

- Mọi connection **assert** invariant thay vì tin rằng process trước đã cấu
  hình: `configure_writer` / `configure_reader` trả `StorageError::Invariant` nếu
  sai.
- `open_reader` dùng `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` và chỉ kiểm
  những pragma có ý nghĩa với reader.
- `Storage::open` = acquire ownership lock → `integrity_check` → `migrate` →
  start writer thread → start read pool. Fail closed khi lock bị giữ, DB hỏng,
  root sai hoặc migration lỗi.
- **Một writer, nhiều reader.** `WriterHandle` chạy một thread
  `wind-storage-writer` với `sync_channel` có sức chứa
  (`StorageOptions::writer_queue_size`, mặc định 1024) và
  `enqueue_timeout_ms` (mặc định 250). Mỗi unit of work là một
  `BEGIN IMMEDIATE` transaction; subscriber chỉ được publish **sau** `commit`.
- Business runtime chỉ thấy `WriteTx` / `ReadConn`; `WriteTx::raw()` chỉ dành cho
  storage adapter và test của chính storage. Platform không bao giờ biết
  `Turn`/`Session`/`ToolCall` là gì.

## 4. Filesystem authority

```text
SQLite:     authoritative metadata
Filesystem: authoritative bytes
```

Artifact được ghi theo thứ tự (ADR-005 §3.1,
`infrastructure/adapters/wind-adapters/src/filesystem/artifacts.rs` — `ArtifactStore::write`
gọi `write_bytes` rồi `finalize_file`):

```text
1. write temp file          (write_bytes)
2. flush + fsync temp file  (write_bytes:265,267 — sync_all trước metadata)
3. atomic rename            (finalize_file; cùng volume mới đi tiếp)
4. SQLite transaction
5. insert metadata (artifacts: storage_key, content_hash, size, provenance, status)
6. commit
```

Lưu ý: `infrastructure/platform/wind-platform/src/filesystem/atomic.rs` là helper
rename **khác** — nó ghi temp rồi `std::fs::rename` nhưng **không** `fsync`, nên không
phải đường artifact dùng fsync bắt buộc. Đừng trộn hai con trỏ này.

Nếu chết giữa bước 3 và 5, file tồn tại nhưng metadata chưa trỏ tới nó; orphan
scanner ghi vào `artifact_orphans` để xử lý. Nếu chết trước bước 3, file nằm trong
`.wind/tmp` — vùng dọn an toàn.

## 5. Idempotency

`command_idempotency(scope, idempotency_key, command_id, command_kind,
payload_hash, disposition, committed_version, event_cursor, result,
received_at)` là bảng duy nhất cho idempotency của command. Cùng key + cùng
payload → trả lại receipt cũ, không mutation mới; cùng key + payload khác →
conflict, không ghi.

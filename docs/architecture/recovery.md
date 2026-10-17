# Recovery, artifact reconciliation và backup (G02)

Trạng thái: triển khai G02. Nguồn: [ADR-004](../adr/ADR-004-sqlite-durability-and-writer.md), [ADR-005](../adr/ADR-005-filesystem-artifact.md), [recovery model](../10-recovery-model.md).

## 1. Startup order (G02 §17)

```text
resolve workspace (canonical root)
      ↓
resolve storage root (validated config)
      ↓
acquire runtime ownership (writer.lock.db EXCLUSIVE)
      ↓
open SQLite + verify pragmas
      ↓
integrity_check → migrate (checksum-verified, forward-only)
      ↓
artifact orphan scan (inflight marker + grace)
      ↓
load authoritative non-terminal sessions/turns
      ↓
validate snapshots (checksum/version) + rebuild projections
      ↓
mark unsafe in-flight phases RECOVERY_HOLD + ghi recovery.started
      ↓
open command/event runtime → READY
```

`RecoveryCoordinator::run` trả `RecoverySummary` (sessions_scanned, sessions_with_hold, snapshots_valid/rejected/missing, events_replayed, orphan_artifacts, temp_removed, quarantined, duration_ms) và log `recovery.started/completed`.

## 2. Recovery không làm

Không replay tool, không gọi model, không chạy shell, không retry external operation. G02 chỉ phân loại state; reconciliation tool/approval thuộc G04. Budget/attempt không bị reset; state không thể giải thích → fail closed (`Corrupt`) hoặc `RECOVERY_HOLD`.

Pause là durable: runtime không tự chuyển PAUSED → RUNNING. Session ACTIVE có turn non-terminal được đánh dấu `execution_phase=RECOVERY_HOLD` và ghi event `recovery.started` một lần (idempotent qua phase).

`RECOVERY_HOLD` **giữ nguyên lease** của runner cũ (`turns.lease_owner`, migration 0017): một process khởi động trong lúc process khác đang chạy turn thì không được cướp turn. Chỉ đường resume tường minh (`clear_phase_if_held`, qua `resume_held_if_safe` — đã từ chối nếu còn model request non-terminal) mới xoá hold **và** lease trong cùng một câu lệnh, vì đó là lúc con người khẳng định runner trước đã chết. Claim (`start_running_if_nonterminal`) từ chối runner khác và trả về tên owner, không cần cột expiry.

## 3. Artifact commit order (ADR-005)

```text
create temp (cùng volume)
   ↓
inflight marker <id>.tmp.inflight (pid + started)
   ↓
write bytes → flush → fsync
   ↓
atomic rename vào artifacts/<2>/<id>/artifact.bin
   ↓
SQLite transaction: metadata + event artifact.created
   ↓
COMMIT → xóa marker → publish
```

Metadata là bước cuối: không bao giờ trỏ file chưa finalize. Rename khác volume bị từ chối.

## 4. Crash matrix

| Điểm crash | Trạng thái sau crash | Phục hồi |
|---|---|---|
| before BEGIN | không mutation/event | retry tự do |
| after mutation, before event | rollback state | không event, không session |
| after event, before COMMIT | rollback cả hai | không event, không session |
| after COMMIT, before response | state + event + receipt tồn tại | retry cùng key → duplicate |
| after temp create | temp + marker mồ côi | scanner xóa sau grace + owner chết |
| after write, before rename | temp có bytes, không metadata | scanner xóa temp |
| after rename, before metadata | file final không metadata | scanner quarantine (không mất bytes) |
| metadata trỏ file thiếu | integrity error | không báo healthy; backup từ chối |

## 5. Orphan scanner

`ArtifactStore::scan_orphans`:

1. Metadata: file thiếu → `metadata_unresolved`; hash/size lệch → `hash_mismatches` (không bao giờ healthy).
2. Temp chưa finalize: bỏ qua `.inflight`; **owner còn sống** hoặc `age < grace` → protect; ngược lại xóa temp + marker, ghi ledger `artifact_orphans`.
3. File final không metadata: owner sống → protect; `age >= grace` → chuyển vào `.wind/quarantine/` (rename) + ledger resolved; không xóa cứng.

Owner liveness trên Windows qua `OpenProcess`+`GetExitCodeProcess`; marker chứa pid + started. Grace mặc định 300s (test inject 0).

## 6. Backup/restore

* `wind backup create`: `VACUUM INTO` (nhất quán, gồm WAL) + copy artifact + manifest hash.
* `wind backup inspect`: verify database + artifact hash; backup hỏng bị từ chối.
* `wind backup restore --dir <backup> --target <root>`: yêu cầu target riêng (từ chối ghi đè ngầm), copy DB + artifact, verify từng hash, `integrity_check`, so schema version, đảm bảo metadata artifact resolve; sau đó root mới mở được bằng runtime.

## 7. Shutdown

`Runtime::shutdown`: dừng nhận mutation → `WriterHandle::shutdown` drain queue tới deadline → đóng connection → nhả ownership. Không báo work hoàn tất giả; pending work được lần bootstrap sau phân loại.

## 8. Known limitations

* TOCTOU/junction khi recovery chưa test (thuộc G04).
* Chưa reconcile external side effect (không thuộc G02).
* Chưa có chính sách retention cho quarantine/backup (G13).
* File snapshot không được tham chiếu trong bảng `snapshots` chỉ bị bỏ qua (không quét/xóa) — snapshot là derived, không ảnh hưởng authority.

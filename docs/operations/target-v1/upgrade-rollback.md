# Nâng cấp và rollback (target-v1)

Trạng thái: **DRAFT** — runbook vận hành, không phải chứng nhận production.
Phạm vi: precondition upgrade, drain/keep-pinned, migration schema, activation nguyên tử, phục hồi khi crash và rollback theo schema. Nguồn: `apps/supervisor/src/{updates,rollback}.rs`.
Đọc trước: [WA10](../../development/target-v1/WA10-production-release.md), [installation](installation.md), [backup-restore](backup-restore.md).

## 1. Thứ tự kiểm tra precondition

`check_preconditions` trả về `UpdateCheck { ok, rejection, reason }`, dừng ở **nguyên nhân đầu tiên**. Thứ tự là chủ đích: kiểm tra định danh rẻ trước, precondition phá hủy (backup/disk) trước quyết định schema.

| # | Bước | Mã từ chối | Điều kiện |
|---|---|---|---|
| 1 | Manifest identity | `MANIFEST_INVALID` | thiếu `manifest_release_id`, `target_release_digest` hoặc `expected_artifact_digest` |
| 2 | Digest khớp artifact | `DIGEST_MISMATCH` | `expected_artifact_digest != target_release_digest` (manifest khác artifact user đã chấp nhận) |
| 3 | Signature policy | `SIGNATURE_MISSING` | `signature_required = true` nhưng `signature_present = false` |
| 4 | Backup | `MISSING_BACKUP` | `backup_present = false` (không có backup đã verify trước upgrade) |
| 5 | Dung lượng | `INSUFFICIENT_DISK` | `free_bytes < required_bytes` |
| 6 | Schema | `SCHEMA_INCOMPATIBLE` | `current_schema != target_schema` và `schema_compatible = false` |
| 7 | Drain | `DRAIN_INCOMPLETE` | `drain_complete = false` |

Chỉ khi `ok = true` mới được chạm vào release đang sống.

## 2. Công việc đang chạy: drain hoặc keep pinned

`RunningWork { pinned_release_digest, compatible_with_target, drainable }` và `DrainMode { DRAIN, KEEP_PINNED }` quyết định số phận từng unit qua `drain_or_pin`:

| Mode / trạng thái | Kết quả |
|---|---|
| `KEEP_PINNED` | vào `kept_pinned` |
| `DRAIN` + `drainable` | vào `drained` |
| `DRAIN` + `compatible_with_target` | vào `kept_pinned` |
| `DRAIN` + còn lại | vào `blocked` |

`DrainReport::is_complete()` true khi `blocked` rỗng. Công việc **không bao giờ bị hot-patch**; unit vừa không drain được vừa không chạy được dưới target sẽ chặn toàn bộ upgrade (`apply_update` trả `committed = false`, giữ nguyên release stable cũ). Work kept-pinned giữ `pinned_release_digest` của nó.

## 3. Migration schema và activation nguyên tử

Migration theo hướng append-only/expand-contract; channel activation nguyên tử. Router pending requests và capture sessions phải sống sót qua upgrade — updater không được terminate bừa. Các boundary (`UpdatePhase`) ánh xạ sang activation phase:

| `UpdatePhase` | `ActivationPhase` |
|---|---|
| `DOWNLOAD` | `PREFLIGHT` |
| `VERIFY` | `SNAPSHOT` |
| `MIGRATE` | `MIGRATE_SCHEMA` |
| `ACTIVATE` | `ACTIVATE` |
| `HEALTH` | `VERIFY` |
| `COMMITTED` | `COMMITTED` |

## 4. Crash matrix và phục hồi

Khi crash ở bất kỳ boundary trước `COMMITTED`, `attempt_activation` gọi `remember_last_good` + `restore_last_good`: release last-good và schema của nó được chọn lại một cách xác định (deterministic), không để lại trạng thái mixed nửa vời.

| Crash tại | `committed` | `crash_phase` | Release/schema hoạt động sau phục hồi |
|---|---|---|---|
| `DOWNLOAD` | false | `DOWNLOAD` | last-good (schema cũ) |
| `VERIFY` | false | `VERIFY` | last-good (schema cũ) |
| `MIGRATE` | false | `MIGRATE` | last-good (schema cũ) |
| `ACTIVATE` | false | `ACTIVATE` | last-good (schema cũ) |
| `HEALTH` | false | `HEALTH` | last-good (schema cũ) |
| `COMMITTED` | true | `None` | candidate mới (crash sau commit là no-op) |

`UpdateOutcome` giữ `kept_pinned` qua mọi kết cục, kể cả khi upgrade bị chặn.

## 5. Rollback theo schema, RPO/RTO và external effects

Rollback chỉ hợp lệ theo policy schema (`rollback_compatible`); unsupported downgrade phải bị chặn rõ. `RollbackPlan` mô tả `from_/to_release_digest`, `from_/to_schema`, `restore_required`, cùng:

- `rpo_ms`: recovery point objective; `None` nghĩa là **binary-only, không restore data**.
- `data_loss_scope`: mô tả tường minh phần dữ liệu có thể mất (ví dụ "writes after the last snapshot (<= 60s)").
- `external_effects`: side effect đã phát ra (email, publish) mà rollback **không hoàn tác được**.

`rollback` trả `RollbackReceipt` với `restored`, `restored_digest`, `schema`, `data_loss_scope`, `rpo_ms`, và `external_effects_undone` (`true` chỉ khi danh sách rỗng). Mọi external effect luôn được báo là **NOT undone** — không có claim hoàn tác. Preserve operation ledger và reconcile trước resume.

## 6. Diễn tập (rehearsal) và ví dụ

`rehearse(plan, fixture)` chạy tuần tự `QUIESCE → SNAPSHOT → SWAP_BINARY → MIGRATE_SCHEMA → RESTORE_DATA → VERIFY`, bỏ `RESTORE_DATA` khi `restore_required = false`; mọi bước `ok` thì `passed = true`. Rehearsal không chạm release sống.

```json
{
  "steps": [
    { "step": "QUIESCE", "ok": true },
    { "step": "SNAPSHOT", "ok": true },
    { "step": "SWAP_BINARY", "ok": true },
    { "step": "MIGRATE_SCHEMA", "ok": true },
    { "step": "RESTORE_DATA", "ok": true },
    { "step": "VERIFY", "ok": true }
  ],
  "passed": true,
  "data_loss_scope": "writes after the last snapshot (<= 60s)",
  "rpo_ms": 60000,
  "external_effects_undone": false,
  "external_effects": ["email:notification"]
}
```

## 7. Vận hành

1. Đo RPO/RTO thực từ rehearsal, không suy từ test count.
2. Mọi đường nâng cấp được công bố phải qua rehearsal; ghi evidence theo run-id.
3. Khi release gate fail: giữ last-good stable, dừng rollout và sửa candidate mới; không sửa artifact đã ký tại chỗ.

# Backup và restore (target-v1)

Trạng thái: **DRAFT** — runbook vận hành, không phải chứng nhận production.
Phạm vi: backup đa store, consistency đa store, xử lý secret, restore vào vùng tách biệt, reconcile external effects và retention. Nguồn: `platform/wind-platform/src/{backup,restore}/mod.rs`, `platform/wind-platform/src/database/paths.rs`.
Đọc trước: [WA10](../../development/target-v1/WA10-production-release.md), [upgrade-rollback](upgrade-rollback.md), [installation](installation.md).

## 1. Backup đa store

`create_backup(sources, backup_root, metadata, mode)` ghi snapshot đã hash dưới `<backup_root>/<backup_id>/` cùng `manifest.json`. Mỗi `BackupSource` gắn một `StoreKind`:

| `StoreKind` | Nội dung |
|---|---|
| `WIND_DB` | `wind.db` — state chính của workspace |
| `ROUTER_DB` | state router |
| `ARTIFACT_REFS` | tham chiếu artifact |
| `PINNED_MANIFESTS` | manifest release/artifact đã pin |

`BackupManifest` là nguồn sự thật duy nhất cho restore, gồm: `backup_id`, `created_at_ms`, `schema_version`, `release_digest`, `entries` (`BackupEntry { store, relative_path, digest, bytes }`), `event_watermarks`, `external_operation_refs`, `includes_secrets`, `excluded_secret_paths`. `verify_backup` re-hash mọi entry và trả `all_match`, `checked`, `missing`, `mismatched`. Thiếu source fail-closed (`MissingSource`); backup trùng id bị `AlreadyExists`.

## 2. Layout trên đĩa

Mọi đường dẫn suy từ storage root `<workspace>\.wind` (`StoragePaths`):

| Đường dẫn | Vai trò |
|---|---|
| `.wind/state/wind.db` | database chính |
| `.wind/runtime/writer.lock.db` | writer lock / ownership |
| `.wind/artifacts` | nội dung artifact |
| `.wind/snapshots` | snapshot trung gian |
| `.wind/backups` | thư mục backup |
| `.wind/quarantine` | vùng cách ly khi restore |
| `.wind/intelligence`, `.wind/tmp` | index và tạm |

## 3. Consistency: Quiesced vs Reconciliation

| `ConsistencyMode` | Điều kiện | Hệ quả |
|---|---|---|
| `Quiesced` | caller đã tắt/drain mọi writer (ordered shutdown) | snapshot nhất quán tại một điểm |
| `Reconciliation` | store vẫn sống | chấp nhận reconciliation rule đã tài liệu hóa trước khi resume |

Chốt rule trước khi backup; không trộn hai chế độ trong cùng một snapshot.

## 4. Secret không bao giờ được gom mặc định

Path có tên giống credential (`secret`, `credential`, `token`, `apikey`, `api_key`, `password`, `private_key`) bị **loại khỏi archive mặc định**, chỉ ghi vào `excluded_secret_paths`. Caller phải opt-in tường minh (`include_secrets`); khi đó `includes_secrets = include_secrets && !excluded.is_empty()`. `BackupSource.path` chỉ tồn tại host-side, không serialize vào manifest.

## 5. Restore vào vùng tách biệt và reconcile

`restore` **không** ghi đè state sống. Snapshot được chiếu vào `target_root/restore-<restore_id>`, verify hash trước mọi write; tamper/missing trả `RestoreError::Integrity` và không tạo thư mục đích. Sau khi chiếu, thứ tự reconcile trước resume:

1. `invalidate_leases(leases, new_generation)`: bump ownership generation cho mọi lease cũ.
2. `resolve_credentials(refs)`: resolve lại credential reference (rỗng/blank là `unresolved`).
3. `rebuild_index(entries)`: dựng lại artifact index, dedupe theo key.
4. `reconcile_effects(effects, probe)`: đối chiếu external effect với nguồn ngoài.

`dispatch_gate_open = effects.dispatch_gate_open() && credentials.unresolved.is_empty()`; `resumed = plan.resume && dispatch_gate_open`. Credential chưa resolve chặn công việc liên quan.

## 6. Hard rule: external effect OUTCOME_UNKNOWN

`reconcile_effects` phân loại theo `ExternalObservation`:

| Observation | Xếp vào | Hành động |
|---|---|---|
| `Committed` | `already_committed` | **không** gửi lại |
| `Absent` | `safe_to_dispatch` | được phép gửi lại |
| `Unknown` | `hold_unknown` | giữ `OUTCOME_UNKNOWN`, **tuyệt đối không blind replay** |

Effect gửi sau backup nhưng trước crash và hiện không quan sát được **ở lại `OUTCOME_UNKNOWN`**; không được dùng snapshot cũ để replay mù. `dispatch_gate_open()` chỉ mở khi `hold_unknown` rỗng. `blind_replay_free()` là nghĩa vụ chứng minh: không id nào vừa `hold_unknown` vừa `safe_to_dispatch`. Operation ledger là authority và không bao giờ bị rollback.

## 7. Retention, lỗi thường gặp và đo lường

- **Retention**: giữ artifact còn được task/lesson/candidate tham chiếu; không để backup hợp lệ trỏ tới file đã mất.
- **Missing file**: `verify_backup` ghi vào `missing`; restore trả `Integrity` trước khi ghi.
- **DB corruption**: fail-closed, cách ly vào `.wind/quarantine`, chọn snapshot verify được gần nhất.
- **Disk full**: `create_backup` trả lỗi `io`; giải phóng dung lượng rồi thử lại, không ghi dở.
- **Denied access**: `ensure`/`create_backup` fail-closed; kiểm ACL trên storage root.
- **RPO/RTO**: đo từ rehearsal restore thực tế trên máy/profile mới, không suy từ test count; ghi kèm `event_watermarks` và `external_operation_refs` để đối chiếu.

## 8. Gate vận hành

1. Một máy/profile mới phải restore và đọc được task/artifacts từ backup.
2. Unresolved effect không được tự động dispatch (`dispatch_gate_open` đóng).
3. Mọi backup/restore dùng để công bố phải qua rehearsal và lưu evidence.

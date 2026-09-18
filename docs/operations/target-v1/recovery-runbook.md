# Runbook phục hồi sự cố — WA10 production

Trạng thái: **draft cho operator handoff**. Nguồn hành vi: `apps/supervisor/src/recovery.rs`
(`IncidentKind`, `RecoveryContext`, `RecoveryOutcome`, `emergency_stop`),
`apps/supervisor/src/health.rs` (`HealthState`, `ProbeKind`, `CrashLoopDetector`),
`apps/supervisor/src/bootstrap.rs` (`safe_diagnostics`). Mọi bước phục hồi là một chuỗi
hữu hạn, được ghi lại; không bước nào im lặng và không đường nào replay lại external effect
chưa biết.

## 0. Nguyên tắc chung

1. Chẩn đoán trước bằng `wind doctor --json` và log đã redact; không đọc/ghi secret value.
2. Chỉ resume khi readiness probe đạt; liveness fail là fatal, readiness fail chỉ degrade.
3. Operation ledger luôn được giữ (`ledger_preserved = true`); dừng việc không phá audit trail.
4. Không sửa artifact đã ký tại chỗ; phục hồi chọn cặp release/schema nhất quán từ last-good hoặc backup.
5. Không blind replay; external effect không quan sát được giữ `OUTCOME_UNKNOWN`.

| Trường `RecoveryContext` | Dùng cho |
|---|---|
| `last_good_available` | STARTUP_FAILURE |
| `backup_available` | MISSING_ARTIFACT, CORRUPTED_DB |
| `disk_ok` | LOW_DISK |
| `router_reachable` | ROUTER_UNREACHABLE |
| `credential_rotation_required` | CREDENTIAL_REVOKE |
| `running_work` | EMERGENCY_STOP |

## 1. STARTUP_FAILURE

- **Triệu chứng:** host/supervisor thoát trước khi ready; `BootstrapOutcome::Rejected` với `INTEGRITY_FAILED`, `SIGNATURE_MISSING`, `UNHEALTHY` hoặc `NO_ARTIFACTS`.
- **Chẩn đoán:** `wind doctor --json`; đọc `IntegrityReport` (tampered/missing), `HealthSnapshot` và release registry (`last_good`, `stable`).
- **Hành động:** nếu `last_good_available` → restore last-good release + schema, rồi verify health trước resume. Nếu không → dừng, không start.
- **Tiêu chí thành công:** readiness probe pass; active release/schema là cặp last-good; `RecoveryOutcome.resolved = true` và `resumed = true`.
- **KHÔNG được làm:** không resume khi thiếu last-good (note `cannot start: no last-good release to restore`); không bỏ qua health; không sửa artifact đã ký.

## 2. STUCK_UNKNOWN_EFFECT

- **Triệu chứng:** effect ngoài máy có thể đã landed nhưng không có receipt; operation còn treo.
- **Chẩn đoán:** đối chiếu `effect_ids` với external id/receipt nếu hệ ngoài quan sát được; nếu không, coi là không quan sát được.
- **Hành động:** query external state (không phá hoại) khi có thể; nếu không → hold `OUTCOME_UNKNOWN`. Ghi `held_unknown = effect_ids`.
- **Tiêu chí thành công:** effect ở lại `OUTCOME_UNKNOWN`, `resolved = true`, `resumed = false`; ledger còn nguyên để reconcile tay.
- **KHÔNG được làm:** **tuyệt đối không blind replay**; không dispatch lại; không đánh dấu success/failure giả từ process exit code.

## 3. MISSING_ARTIFACT

- **Triệu chứng:** task/lesson/candidate tham chiếu artifact nhưng bytes hoặc reference index thiếu.
- **Chẩn đoán:** `wind doctor --json`; đối chiếu `ArtifactDigest`/`ArtifactCheck` (missing), backup manifest và retention refs.
- **Hành động:** restore artifact từ backup; rebuild reference index; reconcile lại các task/lesson bị ảnh hưởng.
- **Tiêu chí thành công:** artifact có bytes + hash verify; `resolved = resumed = true` (chỉ khi `backup_available`).
- **KHÔNG được làm:** không tạo artifact giả/placeholder; không resume task khi ref còn broken; không xóa metadata orphan để "cho sạch".

## 4. LOW_DISK

- **Triệu chứng:** dung lượng dưới reserve floor; admission bị chặn; writer/compaction có thể fail.
- **Chẩn đoán:** `wind doctor --json`; đọc `ResourceReport` (`breaches`, `peak_disk_bytes`) và trạng thái `disk_ok`.
- **Hành động:** giải phóng chỗ an toàn (log/cache/temp tái tạo được) và enforce quota; chỉ admission lại khi trên floor.
- **Tiêu chí thành công:** `disk_ok = true`, `resolved = resumed = true`; không còn breach disk.
- **KHÔNG được làm:** không xóa backup, operation ledger hay artifact được tham chiếu để lấy chỗ; không nâng quota mà không đo.

## 5. CORRUPTED_DB

- **Triệu chứng:** integrity check trên `wind.db`/store fail; query lỗi; checksum lệch.
- **Chẩn đoán:** `wind doctor --json`; xác minh hash backup; xác định store bị hỏng và generation/lease liên quan.
- **Hành động:** restore vào **vùng tách biệt**, verify hashes; invalidate leases/ownership generation; rebuild index; reconcile router/external effects trước resume.
- **Tiêu chí thành công:** backup verify; lease cũ vô hiệu; index rebuild; `resolved = resumed = true` (chỉ khi `backup_available`).
- **KHÔNG được làm:** không restore đè lên live store; không resume trước reconcile; không sửa DB hỏng tại chỗ.

## 6. ROUTER_UNREACHABLE

- **Triệu chứng:** request fail `connection refused`/timeout; model route không phản hồi.
- **Chẩn đoán:** `wind doctor --json`; probe readiness của router; kiểm tra `WIND_ROUTER_URL`/`WIND_ROUTER_ADDR` và token reference.
- **Hành động:** restart router và probe readiness; nếu vẫn không tới → chạy **degraded offline mode**, không nhận request mới.
- **Tiêu chí thành công:** router reachable và readiness pass thì `resolved = resumed = true`; nếu không, giữ degraded và ghi rõ.
- **KHÔNG được làm:** không báo HEALTHY khi chưa reachable; không replay request đã gửi; không đổi route sang provider khác để "che" sự cố.

## 7. BETA_BREACH

- **Triệu chứng:** nghi candidate/beta vượt trust boundary hoặc ghi vào vùng cấm.
- **Chẩn đoán:** kiểm tra beta channel, candidate digest, promotion record và log redact; không đọc secret.
- **Hành động:** stop + quarantine beta channel; rotate/revoke credential beta; freeze mọi promotion.
- **Tiêu chí thành công:** `resolved = true`, `resumed = false`; beta dừng, credential rotate, promotion freeze; stable không bị ảnh hưởng.
- **KHÔNG được làm:** không promote, không xóa evidence/candidate/promotion record; không tuyên bố stable bị ảnh hưởng khi chưa có bằng chứng.

## 8. EMERGENCY_STOP

- **Triệu chứng:** cần dừng toàn bộ công việc đang chạy ngay (operator halt).
- **Chẩn đoán:** liệt kê `running_work`; xác định credential reference cần revoke (chỉ reference).
- **Hành động:** gọi `emergency_stop(reason, running_work)`; terminate work đang chạy và revoke credential theo reference.
- **Tiêu chí thành công:** work dừng, credential revoke đúng; `ledger_preserved = true`; `resolved` theo ledger, `resumed = false`.
- **KHÔNG được làm:** không xóa operation ledger/audit trail; không revoke bằng value; không bật lại work khi chưa có kết luận.

## 9. CREDENTIAL_REVOKE

- **Triệu chứng:** credential bị lộ/thu hồi chủ động; cần thay mà không mở rộng quota.
- **Chẩn đoán:** xác định reference (`env://`, `secret://`), phạm vi grant và budget liên quan.
- **Hành động:** revoke/rotate tại nguồn, re-resolve trong runtime từ reference; resume chỉ khi `!credential_rotation_required`.
- **Tiêu chí thành công:** `resolved = true`; credential cũ vô hiệu; runtime chạy bằng reference mới; bundle redact đúng.
- **KHÔNG được làm:** không ghi value vào log/ticket/bundle; không xóa reference; không suy paid budget từ key/số dư cũ.

## 10. Crash-loop, liveness và readiness

- `CrashLoopDetector` đếm restart trong `window_ms`; `is_crash_looping` khi `restarts_in_window >= max_restarts`; `ceiling_reached` khi tổng restart chạm trần. Crash rải rác không phải loop.
- Liveness fail → `UNHEALTHY`, không ready, fatal (host dừng).
- Readiness fail/`DEGRADED` → vẫn `is_ready`, service degrade nhưng không bị giết.
- **KHÔNG được làm:** không restart vô hạn; không kill service chỉ vì readiness degrade; không nâng trần để che loop.

## 11. Checklist "một người khác thực hiện được"

- [ ] Thu thập đủ `RecoveryContext` (§0) trước khi gọi recovery.
- [ ] Đối chiếu `RecoveryOutcome`: `resolved`, `resumed`, `held_unknown`, `note`, từng `RecoveryStep`.
- [ ] Với `held_unknown`: ghi rõ effect id, bàn giao reconcile tay; không dispatch.
- [ ] Với `EmergencyStopOutcome`: xác nhận `ledger_preserved = true`, danh sách work/credential.
- [ ] Chạy lại `wind doctor --json` sau phục hồi; xác nhận không còn `FAIL`.
- [ ] Ghi run log: command, exit code, thời điểm, người thực hiện.

**Unknown cần đo bổ sung:** chưa có lệnh CLI công khai để liệt kê incident/pending effect; operator
hiện đọc báo cáo recovery + `wind doctor --json`. Ghi nhận để bổ sung surface và fixture ở vòng sau.

# TASK ASSIGNMENT: Worker 3 — Feature F14 & F15 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 3 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F14**: Storage, events và migrations (F14-01 đến F14-07).
  - **F15**: Recovery xuyên process và backup (F15-01 đến F15-07).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w3"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F14:
1. **F14-01**: Migration database mới và bản released cũ; ID/data invariant giữ, migration cũ không sửa.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test migrations`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_01.log`.
2. **F14-02**: Mutation + event/outbox atomic; fault trước/sau commit không tạo nửa transaction.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test transactions`, `cargo test -p wind-adapters --test event_sequence`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_02.log`.
3. **F14-03**: Duplicate event delivery + consumer restart; checkpoint/side effect local không lặp.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test event_sequence -- duplicate` hoặc tests trong `wind-runtime`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_03.log`.
4. **F14-04**: Two-host ownership race; một owner hợp lệ, stale generation không commit.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test durable_runtime g02_second_runtime_for_same_root_is_busy`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_04.log`.
5. **F14-05**: DB busy/locked/read-only/disk quota/corruption trong fixture; error hữu hạn, không mất ledger.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test storage_handle` hoặc tests trong `wind-platform`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_05.log`.
6. **F14-06**: Schema không tương thích binary rollback; từ chối rõ hoặc chạy migration plan được kiểm chứng.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test migrations -- rollback` hoặc `upgrade`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_06.log`.
7. **F14-07**: Power-loss durability chỉ kết luận nếu có VM/power-fault test; process kill không chứng minh power-loss (ghi nhận trung thực status).
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test sqlite_bootstrap`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f14_07.log`.

### Nhóm F15:
1. **F15-01**: Router nhận POST, mất response trước client biết ID; gửi lại cùng key tìm đúng logical request.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_persistence_and_recovery -- idempotent`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_01.log`.
2. **F15-02**: Host crash/router complete/host restart; attach outcome cũ, không request mới hay tool effect trùng.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test durable_runtime` (hoặc `apps/cli/tests/crash_recovery.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_02.log`.
3. **F15-03**: Router unavailable khi host recovery; waiting/recovery_pending đến deadline, không đánh thất bại giả ngay.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_persistence_and_recovery -- recovery_pending`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_03.log`.
4. **F15-04**: Router crash trước dispatch, sau gửi upstream, giữa stream, sau terminal commit; outcome uncertainty trung thực.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_persistence_and_recovery -- crash`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_04.log`.
5. **F15-05**: Backup lúc có task đang chạy, restore sang root mới; đa-store reconciliation đúng, artifact hash đúng.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test restore_gates` (hoặc `tests/system/restore/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_05.log`.
6. **F15-06**: Backup hỏng/mất artifact/wrong schema; phát hiện trước thay dữ liệu đích, rollback restore an toàn.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test restore_gates -- corrupt` (hoặc tests trong `tests/system/restore/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_06.log`.
7. **F15-07**: Restore có external effect unknown; không tự gửi lại; credential hết hiệu lực được resolve lại.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test restore_gates -- wa10_t02` (hoặc test S14).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f15_07.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f14_f15.json` theo schema:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

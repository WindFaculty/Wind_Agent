# TASK ASSIGNMENT: Worker 3 — Feature F19 & F20 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 3 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F19**: Unity Engine Adapter (F19-01 đến F19-06).
  - **F20**: Unreal Engine Adapter (F20-01 đến F20-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Không tải engine installer dung lượng lớn hoặc mua license. Chạy các suite contract/fixture hiện có trong repo (`tests/system/engine_recovery/gates.rs`, `integrations/wind-integration-unity`, `integrations/wind-integration-unreal`).
  - Ghi nhận trung thực: Fixture/Contract test đạt là `PASS` (với `implementation_status=PARTIAL`), native engine execution khi không có license/installed editor là `BLOCKED`.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w3"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F19 (Unity):
1. **F19-01**: Project fixture và C# bridge đúng version; inspect scene/object/component/asset so với manifest độc lập.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unity --lib` hoặc `cargo test -p wind-runtime --test engine_recovery_gates`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f19_01.log`.
2. **F19-02**: Đổi property/import asset; save, đóng/mở lại project để verify persistence.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unity --lib -- persistence` hoặc contract tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f19_02.log`.
3. **F19-03**: Compile/test/build bị lỗi có chủ đích; oracle nhận failure, task không báo success.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unity --lib -- failure` hoặc evaluation tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f19_03.log`.
4. **F19-04**: Domain reload/editor crash sau command; reconnect/reconcile theo operation ID.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test engine_recovery_gates -- unity_crash` (hoặc tương đương trong `engine_recovery/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f19_04.log`.
5. **F19-05**: Hai writer cùng project/binary asset; lock bảo vệ, checkpoint phục hồi được.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unity --lib -- lock` hoặc resource arbitration tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f19_05.log`.
6. **F19-06**: Engine/license/API mismatch; báo unsupported/blocked đúng. C# bridge mock chỉ chứng minh contract.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unity --lib -- version` hoặc mismatch tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f19_06.log`.

### Nhóm F20 (Unreal Engine):
1. **F20-01**: Capability probe theo phiên bản; inspect world/actor/asset có fixture truth.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unreal --lib` hoặc `cargo test -p wind-runtime --test engine_recovery_gates`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f20_01.log`.
2. **F20-02**: Đổi property/import/save/reopen; asset/world đúng và không hỏng reference.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unreal --lib -- property`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f20_02.log`.
3. **F20-03**: Validate/build hoặc app-native check fail; independent verification chặn success.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unreal --lib -- validate`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f20_03.log`.
4. **F20-04**: Editor/bridge crash giữa operation; unknown effect được reconcile, không blind replay.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test engine_recovery_gates -- unreal_crash`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f20_04.log`.
5. **F20-05**: Exclusive lease + snapshot binary assets; conflict không merge text hoặc ghi đè ngoài scope.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unreal --lib -- lease`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f20_05.log`.
6. **F20-06**: Remote Control/editor scripting/runtime capability khác nhau; tool không có được từ chối rõ.
   - Lệnh kiểm tra: `cargo test -p wind-integration-unreal --lib -- capability`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f20_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f19_f20.json` theo schema chuẩn:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED|PARTIAL", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

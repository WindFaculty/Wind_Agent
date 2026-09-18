# TASK ASSIGNMENT: Worker 3 — Feature F25 & F26 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 3 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F25**: Bảo mật, observability và performance (F25-01 đến F25-07).
  - **F26**: Packaging, upgrade, rollback và CI (F26-01 đến F26-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test.
  - Ghi nhận trung thực: Chưa có SLO thì báo `measured/no-approved-threshold`; Clean VM / live installer thực tế nếu thiếu môi trường thì ghi `BLOCKED` hoặc `PARTIAL`.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w3"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F25 (Security, Observability & Performance):
1. **F25-01**: Secret sentinel qua error/URL/provider body/tool output; scan logs/events/artifacts không leak.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test log_contract`, `cargo test -p wind-security --lib -- sanitization`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_01.log`.
2. **F25-02**: Grants hết hạn/revoke/cross-task reuse; denial thực tế, không chỉ UI ẩn nút.
   - Lệnh kiểm tra: `cargo test -p wind-security --test policy` (hoặc `security_gates`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_02.log`.
3. **F25-03**: Session -> task -> worker -> request -> attempt -> artifact -> verification truy vết đầy đủ.
   - Lệnh kiểm tra: `cargo test -p wind-platform --lib -- observability` hoặc `log_contract`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_03.log`.
4. **F25-04**: Tăng tải đến saturation; queue/output/memory bounded, backpressure hoạt động.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test soak_gates -- wa10_t04` (hoặc `tests/system/soak/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_04.log`.
5. **F25-05**: Đo cold/warm startup, retrieval, time-to-first-output, cancel ack; p50/p95 kèm sample count.
   - Lệnh kiểm tra: `cargo test -p wind-cli --test p31_performance_pass`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_05.log`.
6. **F25-06**: Chưa có SLO thì báo measured/no-approved-threshold, không tự chế ngưỡng rồi tuyên bố production PASS.
   - Lệnh kiểm tra: `cargo test -p wind-cli --test p30_doctor_errors_debug`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_06.log`.
7. **F25-07**: Retention không xóa artifacts còn tham chiếu; hết quota thì báo/park đúng.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_retention` và retention tests liên quan.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f25_07.log`.

### Nhóm F26 (Packaging, Upgrade, Rollback & CI):
1. **F26-01**: Build release từ đúng SHA/lockfile; package có đủ binary/dependency của enabled features.
   - Lệnh kiểm tra: `cargo test -p wind-cli --test p32_release_packaging`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f26_01.log`.
2. **F26-02**: Install clean Windows profile/VM, launch desktop + CLI/doctor; đường dẫn Unicode/space.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test installation_gates -- wa10_t01` (hoặc `tests/system/installation/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f26_02.log`.
3. **F26-03**: Upgrade từ released fixture, giữ data/config; signature/hash sai bị từ chối.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test upgrade_gates -- wa10_t03` (hoặc `tests/system/upgrade/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f26_03.log`.
4. **F26-04**: Uninstall theo contract không xóa project/user data; rollback thực hiện được.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test installation_gates -- uninstall`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f26_04.log`.
5. **F26-05**: CI gọi đúng test suites và fail khi critical test fail; ignored/native suites được liệt kê.
   - Lệnh kiểm tra: `cargo test -p wind-cli --test p33_windows_acceptance` (hoặc kiểm tra `.github/workflows/ci.yml`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f26_05.log`.
6. **F26-06**: Product UI thể hiện maturity theo capability; engine experimental không gắn production.
   - Lệnh kiểm tra: `python scripts/generate-capability-catalog.py --check` và tests support-matrix.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f26_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f25_f26.json` theo schema chuẩn:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED|PARTIAL", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

# TASK ASSIGNMENT: Worker 1 — Feature F01 & F02 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 1 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F01**: Architecture, ownership và khả năng đọc của AI (F01-01 đến F01-05).
  - **F02**: Setup, config, CLI và credential (F02-01 đến F02-05).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w1"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F01:
1. **F01-01**: Dựng dependency graph thực tế; cycle/forbidden dependency được chặn bởi gate.
   - Lệnh kiểm tra: `cargo test --test cyclic_dependencies`, `cargo test --test forbidden_imports`, `cargo test --test dependency_direction`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f01_01.log`.
2. **F01-02**: Đối chiếu owner của mỗi state machine/table/policy; consumer ghi trực tiếp state của owner khác bị chặn.
   - Lệnh kiểm tra: `cargo test --test module_boundaries`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f01_02.log`.
3. **F01-03**: Domain thuần không kéo provider HTTP/UI/engine I/O; runtime client không bundle server stack vào renderer.
   - Lệnh kiểm tra: `cargo test --test forbidden_imports`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f01_03.log`.
4. **F01-04**: Kiểm tra README/CAPABILITY catalog links, public entrypoints và schema generation drift.
   - Lệnh kiểm tra: `cargo test --test public_surface` và `python scripts/generate-capability-catalog.py --check`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f01_04.log`.
5. **F01-05**: Đo navigation cost cho 3 thay đổi đại diện (router retry, retrieval, tool validation).
   - Lệnh kiểm tra: `cargo test --test ai_navigation`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f01_05.log`.

### Nhóm F02:
1. **F02-01**: First-run không config, config hợp lệ, thiếu field, unknown field, invalid type; lỗi có mã/hướng dẫn, không in secret.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test config_contract`, `cargo test -p wind-cli --test p25_first_run_and_auth`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f02_01.log`.
2. **F02-02**: Precedence default/file/env/CLI theo contract; config effective nhất quán giữa CLI và desktop.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test config_contract -- precedence`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f02_02.log`.
3. **F02-03**: Model/provider không tồn tại, credential thiếu/hết hiệu lực; không âm thầm dùng tài khoản/model khác.
   - Lệnh kiểm tra: `cargo test -p wind-cli --test p25_first_run_and_auth -- auth`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f02_03.log`.
4. **F02-04**: CLI text/JSON, exit codes, help/version, doctor, UTF-8/đường dẫn tiếng Việt và có khoảng trắng.
   - Lệnh kiểm tra: `cargo test -p wind-cli --test p22_cli_contract`, `cargo test -p wind-cli --test p30_doctor_errors_debug`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f02_04.log`.
5. **F02-05**: Chỉnh config khi task đang chạy; snapshot/pinned settings không thay ngầm.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test config_contract -- dynamic`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f02_05.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f01_f02.json` theo schema:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

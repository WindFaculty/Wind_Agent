# TASK ASSIGNMENT: Worker 1 — Feature F05 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 1 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F05**: Session, task, attempt và completion (F05-01 đến F05-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w1"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F05:
1. **F05-01**: Create/start/pause/resume/fork/archive theo API thực tế; invalid transition bị chặn.
   - Lệnh kiểm tra: `cargo test -p wind-agent --test turn_state_machine`, `cargo test -p wind-adapters --test session_lifecycle`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f05_01.log`.
2. **F05-02**: Task success/failure/partial/cancel; terminal không hồi sinh; retry tạo attempt mới giữ evidence cũ.
   - Lệnh kiểm tra: `cargo test -p wind-agent --test completion`, `cargo test -p wind-adapters --test session_recovery`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f05_02.log`.
3. **F05-03**: DAG nhiều bước, dependency fail, optional step, cycle; scheduler không chạy node chưa đủ điều kiện.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test task_dag` (hoặc `tests/system/delegation/task_dag.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f05_03.log`.
4. **F05-04**: Thiếu một acceptance criterion bắt buộc; không SUCCEEDED dù model nói xong hoặc một test command pass.
   - Lệnh kiểm tra: `cargo test -p wind-agent --test completion -- criteria` hoặc test liên quan trong `adapters/wind-adapters/tests/p21_acceptance.rs`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f05_04.log`.
5. **F05-05**: Task cần user review; deliverable và kết quả task phân biệt phần đã xác minh / phần chờ duyệt.
   - Lệnh kiểm tra: `cargo test -p wind-agent -- review` hoặc module liên quan trong `capabilities/agent/wind-agent/src/completion/`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f05_05.log`.
6. **F05-06**: Request cùng idempotency key + payload giống trả cùng kết quả; payload khác báo conflict, không duplicate mutation.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test control_plane -- idemp` hoặc `cargo test -p wind-router --test router_dispatch_wait`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f05_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f05.json` theo schema:
  `[{"case_id": "...", "feature_id": "F05", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

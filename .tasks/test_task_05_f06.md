# TASK ASSIGNMENT: Worker 2 — Feature F06 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 2 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F06**: Delegation, worker và budget (F06-01 đến F06-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w2"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F06:
1. **F06-01**: Agent chính giao hai task con độc lập, nhận output contract/evidence rồi tích hợp đúng; không chỉ ghép lời worker nói.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test task_dag` (hoặc test trong `tests/system/delegation/task_dag.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f06_01.log`.
2. **F06-02**: Child fail với các policy retry/replace/partial/skip/escalate/fail-parent; verify parent outcome tương ứng.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test task_dag -- policy` (hoặc test liên quan trong `tests/system/delegation/`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f06_02.log`.
3. **F06-03**: Worker mất heartbeat/lease, replacement chạy; kết quả cũ trả muộn bị fenced, không ghi đè winner.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test worker_fencing` (hoặc `tests/system/delegation/worker_fencing.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f06_03.log`.
4. **F06-04**: Max workers và delegation depth tại biên; worker tự spawn vượt quyền bị từ chối.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test task_dag -- limits` hoặc test trong `capabilities/agent/wind-agent/src/scheduler/`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f06_04.log`.
5. **F06-05**: Reserve/settle parent-child budget, retry, cancel và usage unknown; không double-charge ledger hoặc coi unknown là 0.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test budget` (hoặc `tests/system/delegation/budget.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f06_05.log`.
6. **F06-06**: Host restart giữa delegation; task/assignment/lease được reconcile, không dispatch child hai lần ngoài policy.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test delegation_recovery_context` (hoặc `tests/system/delegation/recovery_context.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f06_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f06.json` theo schema:
  `[{"case_id": "...", "feature_id": "F06", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

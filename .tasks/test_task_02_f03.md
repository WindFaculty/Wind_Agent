# TASK ASSIGNMENT: Worker 2 — Feature F03 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 2 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F03**: Desktop, host và control IPC (F03-01 đến F03-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w2"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F03:
1. **F03-01**: Submit task qua desktop; đối chiếu task ID/trạng thái/chi phí với host ledger; UI không mở DB trực tiếp.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test control_plane`, `cargo test -p wind-host --test control_e2e`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f03_01.log`.
2. **F03-02**: Đóng/kill renderer rồi mở lại; task host tiếp tục; snapshot+cursor không mất event hoặc hiển thị outcome trùng.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test control_plane -- reconnect`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f03_02.log`.
3. **F03-03**: Message malformed, oversized, truncated, unknown version; reject trước side effect, host vẫn đáp ứng request hợp lệ tiếp theo.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test ipc_pipe -- malformed`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f03_03.log`.
4. **F03-04**: Kết nối named pipe từ test identity không có quyền, giả peer, sai token; OS/auth layer chặn bằng thử nghiệm thực tế.
   - Lệnh kiểm tra: `cargo test -p wind-platform --test ipc_pipe -- auth`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f03_04.log`.
5. **F03-05**: Pause/cancel/terminate/rollback có semantics khác nhau; UI không hiển thị cancel là đã undo.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test control_plane -- lifecycle_semantics`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f03_05.log`.
6. **F03-06**: Màn hình Mission/Runs/Workspace/Integrations/Skills/Recording/Memory/Beta Lab/Settings: loading, empty, error, reconnect.
   - Đánh giá: Desktop hiện tại là contract shell (chưa build bundle Tauri full). Đánh giá trung thực trạng thái `PARTIAL` hoặc `BLOCKED`, ghi nhận bằng chứng từ `apps/desktop/src/lib.rs` và tests hiện có.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f03_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f03.json` theo schema:
  `[{"case_id": "...", "feature_id": "F03", "priority": "...", "implementation_status": "IMPLEMENTED|PARTIAL", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

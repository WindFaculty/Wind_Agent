# TASK ASSIGNMENT: Worker 3 — Feature F07 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 3 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F07**: Resource arbitration và workspace (F07-01 đến F07-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w3"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F07:
1. **F07-01**: Hai worker sửa worktree riêng; integration kiểm tra base revision, conflict không làm mất dirty changes.
   - Lệnh kiểm tra: `cargo test -p wind-workspace --test path_authority` hoặc test trong `capabilities/workspace/wind-workspace/src/worktrees.rs`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f07_01.log`.
2. **F07-02**: Hai worker đòi cùng editor/project/binary asset; chỉ writer được cấp lease thực thi.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test resource_arbitration` (hoặc `tests/system/delegation/resource_arbitration.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f07_02.log`.
3. **F07-03**: Hai worker cần chuột/bàn phím; một interaction lease, không click xen kẽ; user takeover được xử lý theo contract.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test resource_arbitration -- interaction` (hoặc test liên quan trong `wind-integration-desktop`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f07_03.log`.
4. **F07-04**: Browser context/tab, GPU/encoder, disk quotas theo scope; không cross-context effect.
   - Lệnh kiểm tra: `cargo test -p wind-workspace` và các module resource limits liên quan.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f07_04.log`.
5. **F07-05**: Worker treo chưa dừng thực tế; slot vật lý không bị nhả giả; late result không commit được sau fencing.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test worker_fencing` hoặc `tests/system/delegation/resource_arbitration.rs`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f07_05.log`.
6. **F07-06**: Workspace rename/delete/path traversal/symlink/junction/TOCTOU; resource identity đúng, protected paths giữ nguyên.
   - Lệnh kiểm tra: `cargo test -p wind-workspace --test path_authority`, `cargo test -p wind-platform --test handle_relative`, `cargo test -p wind-adapters --test windows_sandbox`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f07_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f07.json` theo schema:
  `[{"case_id": "...", "feature_id": "F07", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

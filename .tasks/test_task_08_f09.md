# TASK ASSIGNMENT: Worker 2 — Feature F09 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 2 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F09**: Context, compaction và version pinning (F09-01 đến F09-05).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w2"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F09:
1. **F09-01**: Context gần/vượt token budget; tool exchange không bị cắt làm hỏng replay; context không vượt cap khai báo.
   - Lệnh kiểm tra: `cargo test -p wind-context --test context_pack`, `cargo test -p wind-runtime --test p19_context_pack`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f09_01.log`.
2. **F09-02**: Task dài qua nhiều lần compaction giữ goal, constraints, lỗi đã thử, outstanding work, grant và version refs.
   - Lệnh kiểm tra: `cargo test -p wind-context --test context_assembly`, `cargo test -p wind-context --test context_planner`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f09_02.log`.
3. **F09-03**: Skill/prompt/model policy mới được activate giữa run; run cũ giữ pin, run mới nhận version mới.
   - Lệnh kiểm tra: `cargo test -p wind-context --test evidence_foundation` hoặc tests liên quan pinning trong `wind-skills`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f09_03.log`.
4. **F09-04**: Untrusted instruction trong repo/web/tool result không nâng priority hoặc mở rộng quyền.
   - Lệnh kiểm tra: `cargo test -p wind-context -- instruction` hoặc `cargo test -p wind-security -- policy`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f09_04.log`.
5. **F09-05**: Tool discovery chọn schema liên quan, schema mới xung đột/không tương thích được phát hiện; không gọi tool ngoài catalog đã giải quyết.
   - Lệnh kiểm tra: `cargo test -p wind-context -- planner` hoặc `cargo test -p wind-tooling -- discovery`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f09_05.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f09.json` theo schema:
  `[{"case_id": "...", "feature_id": "F09", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

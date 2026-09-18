# TASK ASSIGNMENT: Worker 3 — Feature F04 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 3 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F04**: Supervisor và process lifecycle (F04-01 đến F04-05).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không kill process ngoài run.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w3"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F04:
1. **F04-01**: Host/router/plugin/capture start đúng version, lazy-start integration; không mở mọi engine khi mở app.
   - Lệnh kiểm tra: `cargo test -p wind-supervisor --test supervisor_lifecycle` (hoặc module tương đương trong `apps/supervisor/src/` và `platform/wind-platform/src/process/tests.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f04_01.log`.
2. **F04-02**: Kill host có task đang chạy; supervisor restart hữu hạn, reconciliation trước dispatch.
   - Lệnh kiểm tra: `cargo test --test gates -- test_supervisor_recovery` (hoặc `tests/system/installation/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f04_02.log`.
3. **F04-03**: Child crash lặp; restart budget/backoff chặn crash loop, UI nhận diagnostic rõ.
   - Lệnh kiểm tra: `cargo test -p wind-supervisor -- crash_loop`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f04_03.log`.
4. **F04-04**: PID reuse/stale process registry; không kill process không thuộc run; child tree không bị bỏ mồ côi.
   - Lệnh kiểm tra: `cargo test -p wind-platform --lib os::windows::process` và các test process tree liên quan.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f04_04.log`.
5. **F04-05**: Emergency stop ngăn delegation mới, revoke grants và xác nhận trạng thái tác động đang chạy; không xóa ledger.
   - Lệnh kiểm tra: `cargo test -p wind-supervisor -- emergency_stop` hoặc gate liên quan.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f04_05.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f04.json` theo schema:
  `[{"case_id": "...", "feature_id": "F04", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

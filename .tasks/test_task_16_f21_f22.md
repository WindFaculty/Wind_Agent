# TASK ASSIGNMENT: Worker 1 — Feature F21 & F22 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 1 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F21**: Research và phân tích thị trường (F21-01 đến F21-06).
  - **F22**: Memory và vòng học sau run (F22-01 đến F22-07).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live external source.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w1"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F21:
1. **F21-01**: Dataset fixture có expected totals/rates; verify tính toán, unit/currency/timezone bằng oracle độc lập.
   - Lệnh kiểm tra: `cargo test -p wind-integration-research --lib -- calculation` hoặc tests trong `evaluation/tasks/research`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f21_01.log`.
2. **F21-02**: Mỗi claim có nguồn hỗ trợ đúng nội dung; URL đúng nhưng không hỗ trợ claim phải fail citation check.
   - Lệnh kiểm tra: `cargo test -p wind-integration-research --lib -- claim`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f21_02.log`.
3. **F21-03**: Stale source, publication date khác retrieval date, nguồn mâu thuẫn; báo uncertainty, không bịa kết luận.
   - Lệnh kiểm tra: `cargo test -p wind-integration-research --lib -- source`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f21_03.log`.
4. **F21-04**: Giữ lineage source snapshot/hash -> extraction -> transformation -> report; tái lập được phép tính.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test engine_recovery -- wa07_t04` (hoặc `wa07_t06`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f21_04.log`.
5. **F21-05**: Nhiệm vụ phân tích không có trading/publish grant; external action bị chặn dù model/skill yêu cầu.
   - Lệnh kiểm tra: `cargo test -p wind-integration-research --lib -- adapter`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f21_05.log`.
6. **F21-06**: Live-source verification chỉ khi quyền/mạng cho phép; fixture-based PASS không được quảng cáo là dữ liệu thị trường mới nhất.
   - Ghi nhận trạng thái trung thực (Fixture PASS, Live fetch BLOCKED).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f21_06.log`.

### Nhóm F22:
1. **F22-01**: Run success/fail/cancel tạo evidence bundle đúng source refs, costs, versions; không chứa secret sentinel.
   - Lệnh kiểm tra: `cargo test -p wind-memory --lib -- collection`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_01.log`.
2. **F22-02**: Bài học có scope project/user; truy vấn repo khác không nhận lesson sai phạm vi.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test memory_skills_gates -- wa08_t01` (hoặc `tests/system/memory_skills/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_02.log`.
3. **F22-03**: Source/revision đổi, lesson trái evidence mới, expiry/revoke/delete; không dùng lại lesson invalid.
   - Lệnh kiểm tra: `cargo test -p wind-memory --lib -- invalidation`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_03.log`.
4. **F22-04**: Một run thành công hoặc lỗi không đủ chứng minh nguyên nhân; learner giữ proposed/unknown khi thiếu bằng chứng.
   - Lệnh kiểm tra: `cargo test -p wind-memory --lib -- lessons`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_04.log`.
5. **F22-05**: Không có improvement hợp lệ; no-change hợp lệ, không ép sinh lesson/code mới.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test memory_skills_gates -- wa08_t02`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_05.log`.
6. **F22-06**: Learning budget/batch limit và chống recursion; learner không tự sinh việc vô hạn.
   - Lệnh kiểm tra: `cargo test -p wind-memory --lib`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_06.log`.
7. **F22-07**: Replay ingestion cùng run ID; không tạo memory/candidate duplicate.
   - Lệnh kiểm tra: `cargo test -p wind-memory --lib -- retrieval`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f22_07.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f21_f22.json` theo schema:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

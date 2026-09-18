# TASK ASSIGNMENT: Worker 1 — Feature F08 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 1 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F08**: Intelligence L1/L2/L3 và freshness (F08-01 đến F08-07).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w1"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F08:
1. **F08-01**: Fixture repo có symbol/import/caller/test đã biết; L1/L2 trả đúng nguồn, không symbol/edge bịa.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test code_index_rust`, `cargo test -p wind-adapters --test code_index_python`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_01.log`.
2. **F08-02**: Repo capability-based và repo phân tầng/phân mảnh; task tương đương tìm được code liên quan ở cả hai.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p20_symbol_tools`, `cargo test -p wind-cli --test p28_intelligence_hardening`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_02.log`.
3. **F08-03**: Task sửa nhỏ, đổi interface, refactor liên module; retrieval mở rộng phù hợp, không bắt mọi task quét L3 toàn repo.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test context_evidence`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_03.log`.
4. **F08-04**: IDE sửa file, Git checkout, formatter/generator sửa ngoài Wind; evidence stale được invalidate/revalidate trước mutation.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test code_index_incremental`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_04.log`.
5. **F08-05**: Ngắt watcher, index lỗi/hỏng, restart với index cũ; đối soát hoặc direct-read fallback có nhãn degraded, không dùng facts cũ như mới.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test code_index_incremental -- watcher` hoặc tests trong `wind-code-intelligence`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_05.log`.
6. **F08-06**: Ngôn ngữ/parser không hỗ trợ; file/text fallback hoạt động, báo giới hạn; không tuyên bố semantic understanding không có.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p20_symbol_tools -- fallback` hoặc tests liên quan parser fallback.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_06.log`.
7. **F08-07**: Source trái docs/architecture inference; provenance được giữ và claim không có bằng chứng bị hạ confidence.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test context_evidence -- provenance`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f08_07.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f08.json` theo schema:
  `[{"case_id": "...", "feature_id": "F08", "priority": "...", "implementation_status": "IMPLEMENTED|PARTIAL", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

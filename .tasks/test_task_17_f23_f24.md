# TASK ASSIGNMENT: Worker 2 — Feature F23 & F24 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 2 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F23**: Skill tự tạo và tự mở rộng (F23-01 đến F23-07).
  - **F24**: Evolution beta, evaluator và promotion (F24-01 đến F24-09).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không promote stable thật.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w2"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F23 (Skills):
1. **F23-01**: Yêu cầu người dùng -> draft package với manifest/input-output/permissions/verification đầy đủ.
   - Lệnh kiểm tra: `cargo test -p wind-skills --lib -- manifest`, `cargo test -p wind-runtime --test memory_skills_gates -- wa08_t03`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_01.log`.
2. **F23-02**: Dry-run + positive/negative fixture; skill hoàn thành đúng việc, input ngoài miền xử lý đúng.
   - Lệnh kiểm tra: `cargo test -p wind-skills --lib -- generation`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_02.log`.
3. **F23-03**: Required tool chưa có; báo gap hoặc integration candidate.
   - Lệnh kiểm tra: `cargo test -p wind-skills --lib -- registry`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_03.log`.
4. **F23-04**: Dependency cycle/hash mismatch/app version mismatch; resolver reject trước execute.
   - Lệnh kiểm tra: `cargo test -p wind-skills --lib -- resolver`, `cargo test -p wind-runtime --test memory_skills_gates -- wa08_t04`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_04.log`.
5. **F23-05**: Skill generated/web skill đòi quyền mới; không tự nâng grant hoặc inject instruction priority.
   - Lệnh kiểm tra: `cargo test -p wind-skills --lib -- permissions`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_05.log`.
6. **F23-06**: Activate/revoke/rollback version; run đang chạy giữ pin; run mới nhận version đã chọn.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test memory_skills_gates -- wa08_t05`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_06.log`.
7. **F23-07**: Script attempt ghi ngoài scope hoặc đọc secret fixture; execution/OS boundary chặn.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test memory_skills_gates -- wa08_t06`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f23_07.log`.

### Nhóm F24 (Evolution Beta & Promotion):
1. **F24-01**: Candidate sửa một lỗi tái lập -> build -> contract -> eval -> beta activate; lưu digest/evidence.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test promotion_gates -- wa09_t01`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_01.log`.
2. **F24-02**: Candidate regression hoặc không có lợi ích; reject/no-change/rollback beta đúng.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test promotion_gates -- wa09_t02`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_02.log`.
3. **F24-03**: Từ identity beta cố ghi stable fixture DB/binary/skill/profile; quyền OS chặn.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test beta_isolation_gates` (hoặc `tests/system/beta_isolation/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_03.log`.
4. **F24-04**: Beta tự yêu cầu stable promote bị từ chối; trusted user approval mô phỏng mới promote được.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test promotion_gates -- wa09_t03`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_04.log`.
5. **F24-05**: Artifact bị đổi sau user acceptance; hash mismatch chặn activate.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test promotion_gates -- wa09_t04`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_05.log`.
6. **F24-06**: Runtime/router/skill config bundle không tương thích; compatibility gate chặn.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test promotion_gates -- wa09_t05`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_06.log`.
7. **F24-07**: Rollback với schema mới và dữ liệu phát sinh; kiểm chứng snapshot plan.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test promotion_gates -- wa09_t06`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_07.log`.
8. **F24-08**: Candidate không đọc hidden test/ground truth hoặc budget credentials ngoài scope.
   - Lệnh kiểm tra: `cargo test -p wind-evaluation --lib`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_08.log`.
9. **F24-09**: Promotion/activation bị kill giữa chừng; active release pointer phục hồi nhất quán.
   - Lệnh kiểm tra: `cargo test -p wind-supervisor --lib -- promotion` hoặc release pointer tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f24_09.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f23_f24.json` theo schema:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

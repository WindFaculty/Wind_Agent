# TASK ASSIGNMENT: Worker 1 — Feature F12 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 1 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F12**: Router, credentials, quotas và retry (F12-01 đến F12-09).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí (ghi BLOCKED nếu thiếu budget live).
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w1"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F12:
1. **F12-01**: Submit thành công, same key/same payload, same key/different payload; đếm logical request và physical attempts độc lập.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_dispatch_wait`, `cargo test -p wind-router --test router_persistence_and_recovery`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_01.log`.
2. **F12-02**: Fake provider 429 + Retry-After; chờ đúng quota group, nhả slot khi park, không mở attempt trong thời gian chờ.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_quota_pool`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_02.log`.
3. **F12-03**: Hai key quota độc lập và hai key chung quota; chọn key đúng, không né shared quota bằng đổi key.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_quota_pool -- quota`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_03.log`.
4. **F12-04**: 401/auth invalid, 5xx/transient, invalid request, model unavailable, protocol error; action theo failure taxonomy thực tế.
   - Lệnh kiểm tra: `cargo test -p wind-model --test provider_reliability`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_04.log`.
5. **F12-05**: Breaker open/cooldown/half-open; một probe được cấp, kết quả probe cập nhật đúng health.
   - Lệnh kiểm tra: `cargo test -p wind-model --test provider_reliability -- circuit_breaker`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_05.log`.
6. **F12-06**: Nhiều session/worker; fairness, bounded queue, overload rejection; concurrency vật lý không vượt cap.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_quota_pool -- concurrency`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_06.log`.
7. **F12-07**: Router + gateway cùng tồn tại; số HTTP attempts bằng ledger, không retry nhân tầng.
   - Lệnh kiểm tra: `cargo test -p wind-model --test model_contract`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_07.log`.
8. **F12-08**: Free-only, paid authorized, unknown pricing, pricing stale; route unauthorized không network dispatch.
   - Lệnh kiểm tra: `cargo test -p wind-model --test model_access_policy`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_08.log`.
9. **F12-09**: Usage thiếu/late/duplicate; total accounting không mất, không tính lặp, estimate không giả thành actual.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_retention`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f12_09.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f12.json` theo schema:
  `[{"case_id": "...", "feature_id": "F12", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

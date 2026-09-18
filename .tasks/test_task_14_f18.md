# TASK ASSIGNMENT: Worker 2 — Feature F18 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 2 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F18**: Recording và audio (F18-01 đến F18-08).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không làm đầy ổ cứng thật của người dùng.
  - Phân biệt rõ contract/fixture PASS với real Windows GPU soak PASS (ghi nhận trung thực status).
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w2"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F18:
1. **F18-01**: Start/pause/resume/stop đúng target; decode artifact, kiểm tra timestamps/duration/segments.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test recording_gates` (hoặc `tests/system/recording/gates.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_01.log`.
2. **F18-02**: Window đóng/resize/minimize/capture denied; behavior theo contract, không ghi nhầm cửa sổ.
   - Lệnh kiểm tra: `cargo test -p wind-capture --lib -- window` hoặc tests trong `wind-capture`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_02.log`.
3. **F18-03**: Kill UI/host khi capture còn chạy; segment tiếp tục theo policy, automation pause và marker gián đoạn được ghi.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test recording_gates -- host_crash`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_03.log`.
4. **F18-04**: Kill capture giữa segment; segment finalized decode được, phần đang ghi có recovery status và mất mát được đo.
   - Lệnh kiểm tra: `cargo test -p wind-capture --lib -- segment` hoặc tests trong `tests/system/recording/gates.rs`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_04.log`.
5. **F18-05**: Microphone/system audio/both theo capability; synthetic tone/visual marker đo sync, drift, missing track.
   - Lệnh kiểm tra: `cargo test -p wind-capture --lib -- audio`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_05.log`.
6. **F18-06**: Encoder unavailable/GPU pressure/reset simulation; policy fallback rõ, quality downgrade không bị giấu.
   - Lệnh kiểm tra: `cargo test -p wind-capture --lib -- encoder` hoặc fallback policy tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_06.log`.
7. **F18-07**: Disk low, sleep/resume, recording dài; bounded memory, không mất manifest.
   - Lệnh kiểm tra: `cargo test -p wind-capture --lib -- disk` hoặc retention tests.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_07.log`.
8. **F18-08**: Task activate phiên bản capture mới giữa recording; session đang chạy giữ binary/version cũ.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test recording_gates -- version`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f18_08.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f18.json` theo schema chuẩn:
  `[{"case_id": "...", "feature_id": "F18", "priority": "...", "implementation_status": "IMPLEMENTED|PARTIAL", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

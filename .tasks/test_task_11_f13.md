# TASK ASSIGNMENT: Worker 2 — Feature F13 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 2 (OpenCode)** thực thi kiểm thử cho nhóm tính năng:
  - **F13**: Stream, deadline và replay (F13-01 đến F13-07).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w2"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F13:
1. **F13-01**: Fragmented text/tool arguments, nhiều tool calls xen kẽ, invalid JSON, duplicate IDs; assembler theo contract, chưa complete thì chưa dispatch.
   - Lệnh kiểm tra: `cargo test -p wind-model --test stream_invariants`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_01.log`.
2. **F13-02**: Disconnect SSE rồi reconnect cursor; event replay không tạo attempt mới hoặc chạy tool trùng.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_stream_timeouts -- reconnect` hoặc `apps/cli/tests/router_cli_integration.rs`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_02.log`.
3. **F13-03**: Lỗi sau partial output/commit; không ghép response từ hai provider, báo partial/interrupted đúng.
   - Lệnh kiểm tra: `cargo test -p wind-model --test stream_invariants -- partial`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_03.log`.
4. **F13-04**: Queue/quota/first-meaningful/idle/attempt/logical deadline tại biên; ghi chính xác timer gây kết thúc.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_stream_timeouts`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_04.log`.
5. **F13-05**: Reasoning-only/progress/heartbeat; phân biệt activity với meaningful output theo contract, không kéo dài absolute deadline.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_stream_timeouts -- heartbeat`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_05.log`.
6. **F13-06**: Event retention gap/cursor cũ/wrong generation; gap signal hoặc recovery rõ, không dựng replay giả.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_retention`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_06.log`.
7. **F13-07**: Cancel đua với completion; một terminal winner theo điểm commit của contract; cancel đã thắng không thành success.
   - Lệnh kiểm tra: `cargo test -p wind-router --test router_stream_timeouts -- cancel` hoặc `router_dispatch_wait`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f13_07.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f13.json` theo schema:
  `[{"case_id": "...", "feature_id": "F13", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.

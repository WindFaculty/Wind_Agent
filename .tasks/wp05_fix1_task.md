# TASK SPECIFICATION: WP05-FIX1 — Sửa Regression Control Plane & Hoàn thiện WP05

## 1. Thông tin nhiệm vụ
- **Task ID**: WP05-FIX1-REGRESSION
- **Lần sửa**: Fix lần 1 (tối đa 2 lần)
- **Tài liệu nguồn**: Log lỗi từ Independent Verification của Antigravity.

## 2. Vấn đề phát hiện trong Kiểm thử Độc lập
Bộ test của WP05 (`wp05_native_bridges`) đã pass 5/5. Tuy nhiên, trong quá trình regression test toàn hệ thống, phát hiện 2 test suite quan trọng bị FAIL:
1. `cargo test -p wind-runtime --test control_plane --locked`:
   - `create_start_pause_resume_cancel_semantics` FAILED:
     `thread panicked at control_plane.rs:74:10: called Result::unwrap() on an Err value: Rejected(RuntimeError { code: Internal, message_safe: "runtime failure: agent runtime failure: runtime failure: CAPABILITY_UNSUPPORTED: model \"\" is not in the catalog", retryable: true, correlation_id: "req-30704-1" })`
2. `cargo test -p wind-host --test control_e2e --locked`:
   - `ui_crash_does_not_end_the_task_and_reopen_sees_the_same_outcome` FAILED với cùng lỗi trên.

## 3. Nguyên nhân gốc rễ (Root Cause)
- Tại `runtime/wind-runtime/src/control/handler.rs:238-250`:
  Trong `task_create`, khi có `goal`, handler đã chạy ngay lập tức:
  ```rust
  self.ensure_started(request, &session_id)?;
  let delivery = self.run_coding(request, &session_id, &goal, &workspace_root)?;
  ```
- Việc này dẫn đến:
  - Khi client chỉ tạo task (như trong `control_plane.rs` và `control_e2e.rs`: `client.create_task("new", None, Some("fix bug"), "C1")`), task bị tự động chuyển sang `ACTIVE` và cố gọi router model khi test harness chưa cấu hình model (model `""`), gây panic lỗi `CAPABILITY_UNSUPPORTED`.
  - Phá vỡ invariant `assert_eq!(created.state, "CREATED")`.

## 4. Hướng dẫn sửa chữa (Fix Requirement)
1. Trong `runtime/wind-runtime/src/control/handler.rs`:
   - Trong `task_create`, chỉ tự động thực thi `run_coding` khi có yêu cầu thực thi rõ ràng: ví dụ payload có `execute == true` HOẶC payload có `verify` plan (như trong `wp03_goal_deliverable`).
   - Nếu không có `verify` và không có cờ `execute: true`, `task_create` chỉ tạo session và trả về TaskView ở trạng thái `CREATED` (giữ nguyên hợp đồng ban đầu của control plane).
   - Tác vụ coding có thể được kích hoạt tường minh qua `ControlMethod::TaskExecute` hoặc khi có cờ `execute: true` / `verify`.
2. Đảm bảo:
   - `cargo test -p wind-runtime --test control_plane --locked` -> **9 passed**.
   - `cargo test -p wind-host --test control_e2e --locked` -> **2 passed**.
   - `cargo test -p wind-host --test wp03_goal_deliverable --locked` -> **5 passed**.
   - `cargo test -p wind-desktop --test wp04_desktop_app --locked` -> **5 passed**.
   - `cargo test -p wind-runtime --test wp05_native_bridges --locked` -> **5 passed**.
   - `cargo check --workspace --locked` -> sạch.
3. Hoàn tất file báo cáo `.tasks/wp05_handover.md`.

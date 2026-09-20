# TASK SPECIFICATION: WP04 — Desktop App Dùng Được Hằng Ngày

## 1. Thông tin nhiệm vụ
- **Task ID**: WP04-DESKTOP-APP-DAILY-USE
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (§8 WP04, §10 AC01-AC03) và `product-audit-eea879a-20260920/FINDINGS.md`.

## 2. Mục tiêu
Hoàn thiện lớp ứng dụng Desktop (`apps/desktop` và executable entrypoint) để Khoa có thể sử dụng hằng ngày: thực hiện onboarding (chọn workspace, kiểm tra dependencies, nhập API key), giao nhiệm vụ (Missions), theo dõi tiến độ (Runs: worker tree, tool history, artifacts, patch diff), điều khiển (Pause/Cancel/Emergency-Stop) và khôi phục kết nối (Reconnect) mà không làm mất task chạy nền trên Host.

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **Renderer/UI Isolation**: Renderer tuyệt đối KHÔNG chứa DB, API key plaintext, hoặc shell execution API tự do không giới hạn. Toàn bộ hành động đều qua typed client kết nối tới Host/Supervisor.
2. **Bảo tồn view models hiện có**: Kế thừa và mở rộng các view models đã có trong `apps/desktop/src/` (`AppShell`, `MissionDraft`, `RunsView`, `SettingsView`, `integrations.rs`).
3. **Giới hạn kiến trúc**: Giữ các file code production ≤ 1000 LOC.
4. Chạy `cargo check --workspace` và `cargo test` sạch trước khi bàn giao.

## 4. Các yêu cầu kỹ thuật chi tiết

### Yêu cầu 1: Onboarding Flow & Dependency Probe
- Bổ sung module Onboarding trong `apps/desktop`:
  - Chọn Workspace root.
  - Tự động probe các công cụ phụ thuộc trên máy Windows (dựa trên probe đã kiểm chứng ở WP00): VS Code, Edge, Git, Rust, Python, Blender, Unreal, FFmpeg.
  - Thiết lập cấu hình ban đầu: Nhập API key (xKiro, Google), trần ngân sách ($20), chọn profile ghi hình (1080p60 mặc định).
  - Secret handoff: Khóa bảo mật qua credential store/broker, UI chỉ giữ tham chiếu và trạng thái đã cấu hình.

### Yêu cầu 2: Mission Submission & Deliverable Projection
- Tích hợp `MissionDraft.create` với typed goal submission đã xây dựng ở WP03:
  - Cho phép nhập goal, constraints, criteria.
  - View projection hiển thị Runs:
    - Worker tree & trạng thái nhiệm vụ.
    - Lịch sử công cụ (tool calls/receipts).
    - Deliverable artifact view: Xem patch/diff sinh ra từ sandbox và kết quả verification.

### Yêu cầu 3: Desktop Controls & Reconnect Resiliency
- Tách biệt rõ semantics của các lệnh điều khiển:
  - `Pause`: Tạm dừng dispatch tiếp theo, giữ trạng thái.
  - `Resume`: Tiếp tục tác vụ.
  - `Cancel`: Hủy bỏ tác vụ (không hiển thị như lệnh Undo).
  - `EmergencyStop`: Dừng khẩn cấp toàn bộ mutation, chỉ cho phép đọc.
- Kết nối lại (Reconnect):
  - Đồng bộ snapshot + event cursor.
  - Host generation check: Khi host restart, client nhận biết và yêu cầu resnapshot.
  - UI bị đóng hoặc crash KHÔNG làm hủy tác vụ đang chạy trên Host.

### Yêu cầu 4: Executable Entrypoint cho Desktop
- Cung cấp binary entrypoint cho `apps/desktop` (ví dụ `src/main.rs` hoặc lệnh CLI `wind desktop`) để có thể khởi chạy ứng dụng desktop, lắng nghe hoặc kết nối tới named pipe của Host.

### Yêu cầu 5: Bộ Test Hệ thống WP04 (`tests/system/wp04_desktop_app.rs`)
Viết bộ test hệ thống kiểm chứng:
1. `test_desktop_onboarding_and_dependency_detection`: Kiểm tra flow onboarding và phát hiện đúng các công cụ ngoại vi.
2. `test_desktop_mission_create_and_runs_projection`: Tạo mission, gửi goal tới host, nhận TaskView và hiển thị deliverable/patch.
3. `test_desktop_controls_pause_resume_cancel`: Kiểm tra semantics các nút điều khiển trên AppShell.
4. `test_desktop_ui_close_keeps_host_task_alive`: Đóng kết nối desktop không làm hủy task đang chạy; mở lại kết nối và resync thành công.
5. `test_desktop_renderer_has_no_plaintext_secrets`: Xác thực secret view model chỉ mang dữ liệu đã redact.

## 5. Đầu ra bàn giao (Deliverables)
1. Các file mã nguồn trong `apps/desktop/`.
2. File test hệ thống `tests/system/wp04_desktop_app.rs` đạt 100% pass.
3. Báo cáo Handover `.tasks/wp04_handover.md`.

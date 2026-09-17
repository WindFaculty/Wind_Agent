# TASK ASSIGNMENT: Phase 6 — Tích hợp Wind client, CLI và diagnostics

## Bối cảnh
Theo `wind_agnet_v2.md` và `docs/adr/ADR-017`, các Phase 1–5 đã hoàn thiện toàn bộ lõi Router Service (wire protocol, SQLite persistence, recovery, credential pool, wait-based dispatch loop, và granular timeout hierarchy). Phase 6 thực hiện **tích hợp thực tế vào Wind runtime, Agent composition root, CLI và hệ thống diagnostics**: cho phép Wind chuyển sang sử dụng `RouterModelPort`, người dùng nhìn thấy rõ tiến độ (cooldown, đổi key, nhận phản hồi) mà không rò rỉ secret, và hỗ trợ lệnh CLI quản trị router.

Bạn là **Worker (OpenCode)** thực hiện Phase 6 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

---

## Mục tiêu Phase 6
Tích hợp `RouterModelPort` vào composition root của `wind-runtime`, bổ sung renderer thông điệp tiến độ trên CLI, hỗ trợ lệnh quản trị router (`wind router status/health`), xử lý ngắt kết nối/kết nối lại (reconnect) và báo cáo lỗi có kèm attempt history đã redacted.

---

## Chi tiết công việc bắt buộc

### 1. Chuyển Composition Root sang Router Client (`runtime/wind-runtime`)
- Trong `runtime/wind-runtime/src/composition/providers.rs` (hoặc config runtime):
  - Hỗ trợ cờ cấu hình hoặc biến môi trường: `WIND_ROUTER_URL` / `WIND_ROUTER_ADDR` và `WIND_ROUTER_TOKEN`.
  - Khi cấu hình router service được kích hoạt: Composition root inject `RouterModelPort` vào `AgentRuntime` thay cho `GatewayModelPort`.
  - Giữ lại đường dựng gateway in-process cũ để phục vụ đối chiếu và backward-compatibility theo đúng thỏa thuận ADR-017.

### 2. CLI Progress Rendering & Trạng thái Thân thiện (`apps/cli`)
Khi nhận các event từ Router qua SSE:
- Hiển thị thông báo trạng thái người dùng theo phong cách thân thiện:
  - *"Đang gọi [provider] · [model]"*
  - *"Key bị giới hạn; chuyển sang key dự phòng"*
  - *"Các key đang cooldown; thử lại sau X giây"*
  - *"Đang nhận phản hồi"*
  - *"Hoàn tất"*
- **Nguyên tắc bảo mật tuyệt đối**: Không hiển thị secret, API key hay raw reasoning content ra màn hình người dùng.

### 3. Lệnh Quản trị CLI (`wind router`)
Bổ sung subcommand `wind router` trong `apps/cli`:
- `wind router status` / `health`: Gọi `/health/live` và `/health/ready`, kiểm tra kết nối tới router service, hiển thị trạng thái hoạt động.
- `wind router requests`: Xem danh sách request gần đây / đang xử lý trong service.
- `wind router request <id>`: Xem chi tiết trạng thái, số attempt và lịch sử chẩn đoán của một logical request.

### 4. Cơ chế Reconnect & Ngắt Kết nối (Detached Execution)
- Client ngắt kết nối không đồng nghĩa với hủy request: Router tiếp tục xử lý đến hết deadline và lưu kết quả vào SQLite.
- Client mở lại có thể dùng `request_id` + `after_seq` để truy vấn lại trạng thái và lấy kết quả cuối cùng mà **không tạo request mới**.
- Hủy chủ động (Ctrl+C hoặc lệnh cancel) là thao tác riêng biệt gửi tín hiệu `POST /v1/model-requests/{id}/cancel`.

### 5. Token Usage & Redacted Error Report
- Usage: Phân tách rõ ràng giữa token được ghi nhận thực tế và token chưa xác định (UNKNOWN/null, không tự động biến thành 0).
- Lỗi kết thúc: Trả về thông báo lỗi kèm lịch sử các attempt đã được kiểm duyệt/redacted (thời gian, attempt count, provider/model, lỗi tóm tắt, không lộ secret).

### 6. Bộ Test Bắt Buộc cho Phase 6 (`tests/router_cli_integration.rs` hoặc trong `apps/cli/tests/`)
Viết test suite kiểm chứng:
1. **End-to-End Agent với Router Service**: Chạy một turn coding/chat hoàn chỉnh thông qua `WindRuntime` được inject `RouterModelPort` kết nối tới `wind-router` service thật.
2. **Hiển thị tiến độ sạch**: Kiểm tra log / output render có đầy đủ các thông điệp tiến độ (đang gọi, cooldown, đang nhận phản hồi) và không chứa secret.
3. **Detached Recovery**: Client đóng kết nối khi request đang chạy; sau đó client mới kết nối lại với `request_id` lấy được đúng kết quả cuối.
4. **Lệnh CLI `wind router status`**: Chạy lệnh CLI kiểm tra router service trả về mã 0 và thông tin liveness/readiness chính xác.
5. **Redacted Error History**: Khi request thất bại sau nhiều lần thử, thông báo lỗi chứa attempt history được kiểm duyệt sạch sẽ.

---

## Tiêu chí nghiệm thu Phase 6
1. Composition root hỗ trợ khởi tạo runtime với router service.
2. Lệnh CLI `wind router status` hoạt động chuẩn xác.
3. Toàn bộ các test tích hợp ở mục 6 PASS.
4. Các test Phase 1, 2, 3, 4, 5 tiếp tục PASS.
5. `cargo test -p wind-model` và `cargo test -p wind-cli` tiếp tục PASS.
6. `cargo clippy --workspace --all-targets -- -D warnings` sạch 0 cảnh báo.
7. Báo cáo tổng kết chi tiết cơ chế tích hợp runtime, renderer tiến độ và kết quả kiểm thử.

# TASK ASSIGNMENT: Phase 1 — Hợp đồng Wind–Router và bộ khung service

## Bối cảnh
Theo `wind_agnet_v2.md` và `docs/adr/ADR-017-standalone-router-service-and-request-lifecycle.md` đã được chốt ở Phase 0, Phase 1 xây dựng bộ khung Router Service độc lập (standalone service) và Router Client để Wind có thể gửi một logical request qua HTTP/SSE sang service và nhận kết quả tương đương luồng in-process hiện tại.

Bạn là **Worker (OpenCode)** thực hiện Phase 1 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

## Mục tiêu Phase 1
Xây dựng khung Router Service và Client kết nối, bảo đảm một request đi qua process router riêng và trả kết quả chính xác, thỏa mãn toàn bộ các test hợp đồng bắt buộc.

---

## Chi tiết công việc bắt buộc

### 1. Hợp đồng REST & SSE API (Wire Protocol DTOs)
Định nghĩa schema DTOs (có thể đặt tại `protocol/wind-protocol` hoặc `crates/wind-router` / crate dùng chung):
- `CreateRequest`:
  - `request_id`, `session_id`, `turn_id`
  - `idempotency_key: String`
  - `payload_hash: String`
  - `model_id: String`, `provider_id: Option<String>`
  - `messages`, `tools`, `settings` (temperature, max_tokens, etc.)
  - `budget` (time budget, attempt budget, etc.)
  - `routing_profile`
- `RequestStatusResponse`:
  - `request_id`, `state` (`Queued`, `Running`, `Succeeded`, `Failed`, `Cancelled`, `Expired`)
  - `final_response: Option<ModelResponse>`
  - `error: Option<ProviderError>`
  - `attempts_count: u32`
- SSE Event Envelope:
  - Header: `id: <seq_num>`, `event: model_event`
  - Payload: Canonical `ModelStreamEvent` (giữ nguyên vocabulary P35/P36/P37)
- Endpoints bắt buộc:
  - `POST /v1/model-requests`: Tạo hoặc nhận lại request theo idempotency key.
    - Nếu trùng `idempotency_key` và cùng `payload_hash` -> trả về request hiện có (status 200/201).
    - Nếu trùng `idempotency_key` nhưng khác `payload_hash` -> trả lỗi 409 Conflict.
  - `GET /v1/model-requests/{id}`: Đọc trạng thái và kết quả cuối.
  - `GET /v1/model-requests/{id}/events?after_seq=N`: SSE stream, replay/nối lại các event có `seq > after_seq`.
  - `POST /v1/model-requests/{id}/cancel`: Yêu cầu hủy idempotent.
  - `GET /health/live` và `GET /health/ready`: Liveness và readiness check.

### 2. Router Service Skeleton
- Tạo crate/binary cho service: ví dụ `crates/wind-router` (thêm vào `Cargo.toml` workspace members).
- Sử dụng `tokio` (và server runtime nhẹ nhàng tương thích với workspace).
- Service bind loopback `127.0.0.1` mặc định.
- Tích hợp local auth token (hoặc loopback protection).
- Quản lý in-memory request state machine cho Phase 1 (Phase 2 sẽ thêm persistence SQLite).
- Gọi backend routing core tái sử dụng từ `wind-model` (hoặc adapter) để sinh response / stream.

### 3. Router Client (`RouterModelPort`)
- Tạo client struct (ví dụ `RouterModelPort`) implement trait `wind_agent::ports::model_port::ModelPort` (hoặc tương thích với `GatewayModelPort`).
- Phương thức `execute_and_wait(...)` / `stream(...)`:
  - Client submit request qua `POST /v1/model-requests`.
  - Mở kết nối SSE `GET /v1/model-requests/{id}/events` để nhận event và đẩy vào `GatewayConsumer::on_event`.
  - Nếu SSE bị ngắt, client reconnect với `after_seq` đã nhận cuối cùng.
  - Khi `cancel_token.is_cancelled()`, client gửi `POST /v1/model-requests/{id}/cancel`.
  - Không tự retry provider ở tầng client.

### 4. Bộ Test Bắt Buộc (Integration & Contract Tests)
Viết test suite (ví dụ `crates/wind-router/tests/router_contract.rs` hoặc `tests/` tương ứng) kiểm tra chặt chẽ:
1. **Idempotency**: Submit lặp cùng key/cùng payload -> trả về cùng request, không tạo 2 attempt.
2. **Conflict**: Cùng key nhưng khác payload -> báo lỗi 409 Conflict.
3. **Reconnect**: Ngắt SSE giữa chừng rồi kết nối lại với `after_seq` -> nhận tiếp các event còn lại, không tạo attempt mới cho cùng logical request.
4. **Serialization Integrity**: Response text, reasoning deltas và tool-call fragments được bảo toàn 100% qua chu kỳ serialize/deserialize wire protocol.
5. **Cancel**: Gọi cancel -> request chuyển trạng thái Cancelled và event stream kết thúc an toàn.

---

## Tiêu chí nghiệm thu Phase 1
1. Crate Router Service biên dịch thành công và có thể khởi chạy độc lập.
2. Router Client giao tiếp trơn tru với Router Service qua REST/SSE.
3. Toàn bộ 5 test bắt buộc ở mục 4 PASS.
4. Không làm hỏng các test hiện có (`cargo test -p wind-model` tiếp tục PASS 150/150).
5. Báo cáo tổng kết chi tiết cấu trúc code đã tạo, vị trí file và kết quả test.

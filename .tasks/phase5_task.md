# TASK ASSIGNMENT: Phase 5 — Tách deadline và nhận diện tiến độ stream

## Bối cảnh
Theo `wind_agnet_v2.md` và bằng chứng từ benchmark report (`28/49 failures` bị cắt do trần 120s kế thừa), Phase 5 giải quyết căn nguyên vấn đề này: **thay một trần 120 giây áp dụng chung bằng phân tầng timeout đa lớp (6 loại giới hạn), nhận diện chính xác tiến độ stream (reasoning delta được tính là tiến độ hợp lệ dù chưa có text hiển thị), và phân loại chính xác từng loại timeout kèm timestamp thực tế**.

Bạn là **Worker (OpenCode)** thực hiện Phase 5 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

---

## Mục tiêu Phase 5
Xây dựng phân tầng giới hạn thời gian (6 loại giới hạn), bộ đo tiến độ stream (Progress Tracker), phân loại lỗi timeout có cấu trúc (Typed Timeout Reason), và bộ test bắt buộc giải phóng tắc nghẽn reasoning dài.

---

## Chi tiết công việc bắt buộc

### 1. Phân tầng 6 Loại Giới hạn Thời gian (Timeout Hierarchy)
Định nghĩa profile timeout trong `wind-router` (ví dụ `crates/wind-router/src/timeout.rs`):

| Giới hạn | Phạm vi & Ý nghĩa |
|---|---|
| **Task deadline** | Wind cung cấp từ trên xuống, bao trùm toàn bộ các turn và tool. |
| **Logical request deadline** | Bắt đầu tính ngay từ lúc service nhận request, áp dụng cho: hàng đợi (Queue) + chờ quota (Quota wait) + tất cả các attempt. **Không bao giờ bị reset khi retry**. |
| **Attempt timeout** | Thời gian tối đa cho 1 physical attempt gọi provider (hỗ trợ cấu hình lên tới **360 giây** cho reasoning models như `qwen3.8-flash`, nhưng luôn bị chặn bởi logical deadline còn lại). |
| **First meaningful event timeout** | Thời gian tối đa chờ chunk dữ liệu hữu ích đầu tiên (vd: 30s - 60s). |
| **Stream idle timeout** | Thời gian tối đa cho phép giữa 2 chunk dữ liệu hữu ích liên tiếp (vd: 15s - 30s). Nếu stream bị đơ giữa chừng $\rightarrow$ idle timeout kích hoạt. |
| **Transport cleanup grace** | Thời gian dừng worker và giải phóng tài nguyên kết nối an toàn (vd: 3s - 5s). |

### 2. Nhận diện Tiến độ Stream (Stream Progress Tracker)
Xây dựng bộ theo dõi tiến độ gắn vào luồng stream attempt:
- **Tiến độ hữu ích (Meaningful Progress)** gồm:
  - `ReasoningDelta` (hoặc thinking block tokens: được tính là tiến độ stream hợp lệ, reset bộ đếm idle timeout dù chưa có visible text!).
  - `TextDelta` (token nội dung hiển thị).
  - `ToolCallStarted` / `ArgumentsDelta` (mảnh gọi tool).
- **KHÔNG được tính là tiến độ**:
  - SSE heartbeat / ping / comment keepalive (`: ping`).
  - Event nội bộ của service (`Started`, `TransportConnected`).
- **Ghi nhận telemetry trên Attempt**:
  - `first_byte_at_utc`
  - `first_meaningful_chunk_at_utc`
  - `last_meaningful_chunk_at_utc`
  - `max_idle_ms` (khoảng idle dài nhất ghi nhận được)
  - Đếm số lượng: `reasoning_chunks_count`, `content_chunks_count`, `tool_chunks_count`.

### 3. Phân loại Lỗi Timeout Chuẩn hóa (Typed Timeout Reason)
Khi xảy ra timeout, không trả lỗi chung chung mà phải phân loại rõ trong `ProviderError` / `RequestStatusResponse`:
```rust
pub enum TimeoutKind {
    QueueTimeout,                   // Quá hạn khi nằm trong hàng đợi
    QuotaWaitTimeout,               // Quá hạn khi đang chờ quota/cooldown
    FirstMeaningfulEventTimeout,    // Provider kết nối nhưng không phát sinh token nào
    StreamIdleTimeout,              // Stream đứng giữa chừng quá idle_timeout
    AttemptDurationTimeout,         // Một lần gọi provider vượt trần attempt
    LogicalDeadlineExceeded,        // Hết ngân sách thời gian tổng của logical request
}
```
- **Nguyên tắc Circuit Breaker**: Timeout do phía client hoặc timeout cục bộ (Queue, QuotaWait, LogicalDeadline) **tuyệt đối KHÔNG được đánh dấu làm sập mạch provider (Provider Outage)**.

### 4. Kiểm tra Ngân sách Khả thi Trước Attempt (Pre-attempt Feasibility Check)
- Khi request chuẩn bị mở attempt (sau khi vừa thoát khỏi hàng đợi hoặc vừa hết cooldown):
  - Tính thời gian còn lại đến `deadline_utc`.
  - Nếu thời gian còn lại nhỏ hơn **ngân sách tối thiểu khả thi** (min viable attempt budget, ví dụ < 5 giây):
    - **KHÔNG mở attempt vật lý vô ích** (tránh tốn token/tiền vô ích).
    - Kết thúc ngay request với lỗi `LogicalDeadlineExceeded`.

### 5. Bộ Test Bắt Buộc cho Phase 5 (`tests/router_stream_timeouts.rs`)
Viết test suite kiểm chứng:
1. **Reasoning dài > 120s hoàn tất thành công**: Mô phỏng model stream reasoning liên tục (mỗi 1s phát 1 reasoning delta trong suốt 130s); attempt hoàn tất thành công khi có đủ budget, không bị cắt ở mốc 120s.
2. **Heartbeat không cứu được timeout**: Provider chỉ gửi SSE ping/heartbeat mà không gửi token nào $\rightarrow$ `FirstMeaningfulEventTimeout` kích hoạt đúng hạn.
3. **Stream đơ giữa chừng**: Stream phát 5 token rồi ngừng hoàn toàn $\rightarrow$ `StreamIdleTimeout` kích hoạt và ngắt kết nối.
4. **Không tạo attempt khi thiếu ngân sách**: Chờ quota chỉ còn 2s trước deadline $\rightarrow$ Router từ chối tạo attempt mới, chuyển `Expired` ngay lập tức.
5. **Timeout cục bộ không làm Provider Outage**: Request bị `QueueTimeout` hoặc `LogicalDeadlineExceeded` không làm provider health bị chuyển sang circuit OPEN.
6. **Mọi timeout giải thích được bằng loại và timestamp**: Kiểm tra payload lỗi trả về xác nhận có đủ `TimeoutKind`, `elapsed_ms`, và các mốc thời gian telemetry.

---

## Tiêu chí nghiệm thu Phase 5
1. Hệ thống phân tầng 6 loại timeout và bộ theo dõi tiến độ stream hoạt động chuẩn xác.
2. Toàn bộ 6 test bắt buộc ở mục 5 PASS.
3. Các test Phase 1, 2, 3, 4 tiếp tục PASS.
4. `cargo test -p wind-model` tiếp tục PASS (150/150).
5. `cargo clippy -p wind-router --all-targets -- -D warnings` sạch 0 cảnh báo.
6. Báo cáo tổng kết chi tiết cấu trúc phân tầng timeout, cơ chế reasoning progress tracking và kết quả kiểm thử.

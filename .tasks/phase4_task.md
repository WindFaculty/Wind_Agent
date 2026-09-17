# TASK ASSIGNMENT: Phase 4 — Thay vòng dispatch bằng điều phối có chờ

## Bối cảnh
Theo `wind_agnet_v2.md` và `docs/adr/ADR-017`, Phase 3 đã hoàn thành Credential Pool và quản lý quota group. Phase 4 nâng cấp toàn diện cơ chế dispatch: **thay hành vi duyệt một lượt rồi exhausted bằng vòng điều phối có chờ (wait-based routing) dựa trên trạng thái và thời gian**, phân loại chính xác từng nhóm lỗi (rate limit, 5xx, auth, payload, context, deadline), bảo đảm tính công bằng giữa các session và triệt tiêu retry storm.

Bạn là **Worker (OpenCode)** thực hiện Phase 4 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

---

## Mục tiêu Phase 4
Triển khai bộ điều phối dispatch có chờ đầy đủ, xử lý chuẩn hóa tất cả các loại lỗi theo bảng hành vi, tích hợp backoff có jitter, giới hạn hàng đợi, cơ chế công bằng (session fairness), và bộ test kiểm chứng bắt buộc.

---

## Chi tiết công việc bắt buộc

### 1. Bảng Hành vi Dispatch chuẩn hóa theo Sự kiện
Mở rộng bộ dispatch runner trong `wind-router` tuân thủ đúng bảng quy định tại `wind_agnet_v2.md`:

| Sự kiện / Lỗi | Hành vi bắt buộc |
|---|---|
| **Rate limit (429)** | Ghi cooldown cho key và quota group. Thử key độc lập khác; nếu hết key thì chuyển `WaitingRetry` chờ đến thời điểm hợp lệ sớm nhất (nếu còn trong deadline). **Chờ cooldown KHÔNG tiêu tốn attempt budget**. |
| **Lỗi mạng / 5xx tạm thời** | Retry có backoff hàm mũ + jitter trong ngân sách attempt/thời gian. |
| **Key auth lỗi (401/403)** | Cách ly (quarantine) key đó; chuyển sang key hợp lệ khác; **tuyệt đối KHÔNG retry lại cùng key lỗi**. |
| **Payload sai (400)** | Trả lỗi request ngay lập tức (`InvalidRequest`); **KHÔNG quay vòng thử key khác**. |
| **Context quá dài (ContextOverflow)** | Trả lỗi ngay để Wind xử lý context (nén/cắt tỉa); **KHÔNG quay vòng thử key khác**. |
| **Deadline tổng hết** | Kết thúc request với trạng thái `Expired`, ngừng lập lịch retry. |
| **Lỗi sau commitment** | Trả lỗi `Interrupted` ngay; **tuyệt đối KHÔNG retry hay ghép response từ attempt khác**. |

### 2. Các Ràng buộc Bổ sung Bắt buộc
- **Không rút ngắn `Retry-After`**: Nếu provider trả header hoặc hint `Retry-After: Ns`, phải chờ đủ $N$ giây, không được rút ngắn để thử sớm.
- **Giới hạn ngân sách kép**: Có giới hạn tổng physical attempts (vd: max 5) và giới hạn attempts trên mỗi key cụ thể (vd: max 2-3 per key) để tránh loop vô hạn trên 1 provider không ổn định.
- **Hàng đợi có giới hạn (Bounded Queue)**: Giới hạn số lượng request đang chờ trong queue để bảo vệ bộ nhớ; từ chối (báo 503 / 429) khi quá tải.
- **Công bằng giữa các session (Session Fairness)**: Khi nhiều session cùng gửi request và số lượng key/slot hạn chế, điều phối công bằng (round-robin / fair queuing theo `session_id`), ngăn chặn 1 task/session chiếm dụng toàn bộ tài nguyên pool.
- **Tách biệt Slot Chờ vs Slot Transport đang chạy**: Worker transport chưa dừng thật (chưa cleanup socket/channel) vẫn phải giữ slot concurrency tương ứng cho đến khi giải phóng hoàn toàn.
- **Hủy tức thì (Cancellable Wait)**: Khi request đang ngủ chờ cooldown hoặc backoff, nếu nhận tín hiệu Cancel từ client hoặc timeout, phải ngắt ngủ lập tức và chuyển `Cancelled` an toàn.

### 3. Bộ Test Bắt Buộc cho Phase 4 (`tests/router_dispatch_wait.rs`)
Viết test suite kiểm chứng toàn diện:
1. **Chuỗi 429 $\rightarrow$ đổi key $\rightarrow$ chờ $\rightarrow$ thành công**: Kịch bản chạy trọn vẹn từ 429 key A $\rightarrow$ đổi key B $\rightarrow$ 429 key B $\rightarrow$ chờ cooldown $\rightarrow$ resume thành công.
2. **5xx Transient Retry**: Lỗi mạng/5xx tạm thời retry có backoff/jitter và hoàn tất thành công trong ngân sách.
3. **Payload sai không đổi key**: Request mang payload lỗi (400) thất bại ngay lập tức, không tiêu hao các key khác.
4. **Context Overflow thất bại ngay**: Model báo context length vượt mức cho phép $\rightarrow$ fail ngay lập tức để Wind nhận biết.
5. **Hết deadline khi đang chờ**: Request đang trong trạng thái chờ cooldown nhưng tổng deadline hết $\rightarrow$ chuyển `Expired`, không tạo attempt quá hạn.
6. **Cancel ngắt chờ lập tức**: Request đang chờ cooldown 30s; client gửi cancel $\rightarrow$ thoát chờ ngay lập tức, chuyển trạng thái `Cancelled`.
7. **Session Fairness**: Session 1 gửi dồn dập 5 request, Session 2 gửi 1 request; hệ thống điều phối công bằng cho Session 2 được phục vụ, không bị Session 1 chiếm trọn slot.
8. **Transport Slot Lifecycle**: Concurrency slot chỉ được giải phóng sau khi worker transport kết thúc dọn dẹp hoàn toàn.

---

## Tiêu chí nghiệm thu Phase 4
1. Bộ dispatch có chờ vận hành chuẩn xác theo bảng hành vi và tất cả ràng buộc bổ sung.
2. Toàn bộ 8 test bắt buộc ở mục 3 PASS.
3. Các test Phase 1, 2, 3 (`router_contract.rs`, `router_persistence_and_recovery.rs`, `router_quota_pool.rs`) tiếp tục PASS.
4. `cargo test -p wind-model` tiếp tục PASS (150/150).
5. `cargo clippy -p wind-router --all-targets -- -D warnings` sạch 0 cảnh báo.
6. Báo cáo tổng kết chi tiết cơ chế wait-based routing, session fairness và kết quả kiểm thử.

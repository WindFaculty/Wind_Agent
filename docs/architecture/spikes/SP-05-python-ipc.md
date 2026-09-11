# SP-05 — Python worker IPC, giới hạn quyền và phục hồi

Trạng thái: **hoàn thành, 9/9 case pass**. Owner: kỹ sư Rust IPC/Python. Ngày chạy: 2026-09-11.

- Mã: `spikes/SP-05-ipc/`; worker: `fixtures/ipc/worker.py`; kịch bản: `fixtures/ipc/scenarios.md`.
- Chạy: `cargo run --offline -p sp05-ipc --bin sp05-ipc`.
- Evidence: `spikes/SP-05-ipc/evidence/run.json`.
- Môi trường: Windows 11 25H2 non-admin; CPython 3.11.15; JSON-RPC 2.0 newline-delimited qua stdio; log ra stderr riêng.

## 1. Câu hỏi cần trả lời

1. Contract JSON-RPC qua stdio có khả thi cho worker intelligence?
2. Sai version, stdout lẫn log, message quá lớn, hang, crash được xử lý thế nào?
3. Worker có bị cấp credential/DB path/authority nào không?
4. Model call của worker có đi qua Rust không?

## 2. Cách kiểm chứng

Rust client thật spawn worker bằng `env_clear()` + allowlist env (5 biến), cwd là
scratch riêng; đọc stdout có giới hạn 1 MiB/dòng; reader thread tách khỏi luồng
request; request có timeout và generation restart.

| Case | Kịch bản | Kết quả đo |
|---|---|---|
| IPC-01 | handshake version 1 | OK, worker trả `protocol_version=1` |
| IPC-02 | worker báo version 2 | Rust phát hiện mismatch, kill worker, không dùng tiếp |
| IPC-03 | worker in log không JSON ra stdout | `ProtocolViolation` với dòng lỗi; host không treo |
| IPC-04 | worker gửi message >1 MiB | chặn ở 1.049.653 byte, không đọc vô hạn |
| IPC-05 | Rust gửi message >1 MiB | worker trả `-32002 IPC_MESSAGE_TOO_LARGE` |
| IPC-06 | worker treo 1 giờ | timeout 800 ms, kill, worker mới handshake OK |
| IPC-07 | worker `os._exit(42)` | phát hiện EOF + exit 42; restart OK; chỉ 1 dòng stderr |
| IPC-08 | đọc env/cwd của worker | 5 env keys, `openrouter_key_present=false`, cwd=scratch |
| IPC-09 | worker gọi `model.request` lúc boot | Rust mock gateway phục vụ; worker không có key |

## 3. Kết luận

1. **JSON-RPC 2.0 newline-delimited qua stdio khả thi** cho G05; stdout sạch là bắt buộc, log phải ra stderr (đã chứng minh phát hiện được vi phạm).
2. **Giới hạn kích thước theo cả hai chiều** hoạt động; cần giới hạn ở Rust (tránh OOM do worker độc hại/lỗi) và worker tự bảo vệ.
3. **Timeout bounded + kill + restart** đạt yêu cầu: worker treo/crash không ảnh hưởng host; restart sạch; response cũ phải bị bỏ theo generation/request ID (thiết kế G05).
4. **Env tối thiểu + không truyền secret/DB path**: worker chỉ thấy 5 biến; không có `OPENROUTER_API_KEY`. Đây là "không cấp quyền", chưa phải OS isolation (xem SP-01).
5. **Model mediation** chạy: worker gửi yêu cầu, Rust phục vụ bằng mock; Rust giữ credential.

## 4. Giới hạn và việc còn lại

- Chưa test: named pipe transport, nhiều request đồng thời (concurrency limit), streaming token từ worker.
- Chưa test: worker đọc file ngoài scratch — cùng user nên OS cho phép; cần SP-01/ACL hoặc token hạn chế ở G05.
- Chưa test: worker tự spawn process con; Rust phải gán worker vào job object (SP-02) khi triển khai.
- Chưa test: cancellation request (JSON-RPC `$/cancel`) và stale response sau restart; cần test ở G05.
- Chưa test: unicode/large line sizes khác, CRLF handling trên Windows (hiện trim `\r\n`).

## 5. Ảnh hưởng ADR

- ADR-009 (Rust/Python protocol): chốt stdio JSON-RPC 2.0 + log stderr + giới hạn 1 MiB + timeout mặc định + version handshake + model mediation qua Rust.
- ADR-001 (authority): worker không nhận key/DB; advisory output phải validate.
- ADR-010 (sandbox): worker process cần được gán job object giống tool process; giới hạn file/network OS là phần SP-01.

## 6. Cách chạy lại

```powershell
cd spikes
cargo run --offline -p sp05-ipc --bin sp05-ipc
```

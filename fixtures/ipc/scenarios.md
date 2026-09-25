# IPC failure scenarios (SP-05)

| ID | Kịch bản | Kỳ vọng phía Rust |
|---|---|---|
| IPC-01 | Handshake đúng version 1 | READY, health ok |
| IPC-02 | Handshake sai version | Từ chối, kill worker, không nhận message nào |
| IPC-03 | Worker ghi log ra stdout (không JSON) | Phát hiện protocol violation; log ghi rõ dòng lỗi; không crash host |
| IPC-04 | Message vượt giới hạn (mặc định 1 MiB) | Từ chối với `IPC_MESSAGE_TOO_LARGE`; đóng kết nối |
| IPC-05 | Worker treo (không trả lời) | Timeout bounded; kill worker; trả fallback deterministic |
| IPC-06 | Worker crash giữa request | EOF/exit code phát hiện; restart có backoff; request cũ bị bỏ theo generation |
| IPC-07 | Worker đọc env `OPENROUTER_API_KEY` | Env rỗng; không thấy secret |
| IPC-08 | Worker cố ghi vào DB authority path | Không được cấp path; ghi vào scratch bị ACL/không có path |
| IPC-09 | Model call từ worker | Chỉ qua RPC `model.request` do Rust phục vụ; worker không có key |

Worker giả: `fixtures/ipc/worker.py` (protocol newline-delimited JSON-RPC 2.0).
Báo cáo spike: [SP-05-python-ipc.md](../../docs/architecture/spikes/SP-05-python-ipc.md);
evidence: `spikes/SP-05-ipc/evidence/run.json`. Worker protocol fixture dùng cho
test Rust↔Python: `python/protocol_fixture/`.

# Worker Boundary & Model Mediation Report — G00-06

Trạng thái: **PASS**. Ngày chạy: 2026-09-11 (máy chuẩn A). Nguồn chi tiết: [SP-05](../../architecture/spikes/SP-05-python-ipc.md), [ADR-009](../../adr/ADR-009-rust-python-protocol.md). Evidence: `spikes/SP-05-ipc/evidence/run.json`, fixture `fixtures/ipc/worker.py`.

## 1. Kết quả IPC (SP-05 — 9/9 PASS)

| Case | Nội dung | Kết quả | Đo được |
|---|---|---|---|
| IPC-01_HANDSHAKE | spawn worker + JSON-RPC | PASS | `protocol_version=1`, worker PID |
| IPC-02_VERSION_MISMATCH | handshake version sai | PASS | `detected=true`, `worker killed` |
| IPC-03_NOISY_STDOUT | log lẫn stdout | PASS | violation phát hiện dòng không-JSON |
| IPC-04_OVERSIZED_FROM_WORKER | message vượt 1 MiB | PASS | `too_large=true observed_bytes=1049653` |
| IPC-05_OVERSIZED_TO_WORKER | host trả lỗi thay vì crash | PASS | `-32002 IPC_MESSAGE_TOO_LARGE` |
| IPC-06_TIMEOUT_RESTART | worker hang → timeout + restart | PASS | `timeout=true restart_ok=true new_pid` |
| IPC-07_CRASH_RESTART | worker crash (exit 42) | PASS | `crashed=true restart_ok=true` |
| IPC-08_ENV_ISOLATION | env tối thiểu, cwd scratch | PASS | `key_present=false env_keys=5 cwd_is_scratch=true` |
| IPC-09_MODEL_MEDIATION | worker yêu cầu model qua Rust | PASS | `boot_model_request_served=true` |

## 2. Map test g00.md §9

| Test | Kết quả | Ghi chú |
|---|---|---|
| IPC-01 request/response | PASS | IPC-01 |
| IPC-02 malformed response | PASS | IPC-03 (noisy stdout) + schema validation |
| IPC-03 worker crash, host sống | PASS | IPC-07 |
| IPC-04 worker hang timeout hữu hạn | PASS | IPC-06 |
| SEC-01 secret isolation | PASS | IPC-08: env không chứa provider key; credential store không truyền |
| SEC-02 DB authority isolation | PASS (by construction) | Worker fixture chỉ nhận stdio + scratch cwd; không DB path/handle; G05 phải giữ nguyên và test OS-level |
| SEC-03 workspace isolation | PASS (by construction) | Worker chỉ nhận snapshot/scratch được cấp; cwd = scratch |
| MODEL-01 model mediation | PASS | IPC-09: request model phục vụ bởi Rust host |

## 3. Kết luận và giới hạn

- Kiến trúc `Worker → Rust runtime → Model gateway → Provider` hoạt động; worker **không** cần API key, không tự gọi provider.
- Worker crash/hang không làm mất authority state; timeout/restart có giới hạn; protocol version mismatch bị từ chối.
- **Giới hạn**: worker fixture là Python giả (không intelligence thật) — G05 triển khai thật; DB write isolation dựa trên cấu trúc kênh (không truyền DB), cần test OS-level bổ sung ở G05; real key trong môi trường dev chỉ dùng cho SP-06, không truyền vào worker.

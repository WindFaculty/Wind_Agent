# TASK ASSIGNMENT: Phase 2 — Lưu request, attempt và phục hồi restart

## Bối cảnh
Theo `wind_agnet_v2.md` và `docs/adr/ADR-017`, Phase 1 đã hoàn thành bộ khung Router Service (in-memory) và Client. Phase 2 bổ sung **tầng lưu trữ bền vững (Persistence)** bằng SQLite (WAL mode) và **State Machine phục hồi qua Restart**, bảo đảm request không biến mất khi client hoặc router khởi động lại, không bao giờ tạo 2 kết quả cuối cho một request, và xử lý minh bạch các attempt có trạng thái chưa xác định.

Bạn là **Worker (OpenCode)** thực hiện Phase 2 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

---

## Mục tiêu Phase 2
Chuyển đổi `RequestRegistry` / state engine từ in-memory sang SQLite persistence, hỗ trợ vòng đời phục hồi đầy đủ qua restart/crash, và thỏa mãn toàn bộ các kiểm thử phục hồi bắt buộc.

---

## Chi tiết công việc bắt buộc

### 1. Schema SQLite bền vững (`crates/wind-router/src/persistence.rs` hoặc `storage.rs`)
Dùng `rusqlite` (đã có trong workspace `[workspace.dependencies] rusqlite = { version = "0.31.0", features = ["bundled"] }`):
- Bật WAL mode (`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;`).
- Các bảng bắt buộc:
  1. `router_requests`:
     - `request_id TEXT PRIMARY KEY`
     - `idempotency_key TEXT NOT NULL`
     - `payload_hash TEXT NOT NULL`
     - `payload_json TEXT NOT NULL`
     - `state TEXT NOT NULL` (`Queued`, `Running`, `WaitingRetry`, `RecoveryRequired`, `Succeeded`, `Failed`, `Cancelled`, `Expired`)
     - `created_at_utc TEXT NOT NULL`, `updated_at_utc TEXT NOT NULL`
     - `deadline_utc TEXT NOT NULL`
     - `next_eligible_at_utc TEXT`
     - `committed INTEGER NOT NULL DEFAULT 0`
     - `attempts_count INTEGER NOT NULL DEFAULT 0`
     - `owner_generation INTEGER NOT NULL DEFAULT 1`
     - `final_response_json TEXT`, `error_json TEXT`
     - Unique index trên `(idempotency_key)` để bảo vệ conflict/idempotency.
  2. `router_attempts`:
     - `attempt_id TEXT PRIMARY KEY`
     - `request_id TEXT NOT NULL REFERENCES router_requests(request_id)`
     - `attempt_number INTEGER NOT NULL`
     - `generation INTEGER NOT NULL`
     - `provider_id TEXT NOT NULL`, `model_id TEXT NOT NULL`
     - `credential_ref TEXT NOT NULL` (CHỈ LƯU ID/REF, KHÔNG LƯU SECRET)
     - `started_at_utc TEXT NOT NULL`, `finished_at_utc TEXT`
     - `outcome TEXT NOT NULL` (`Running`, `Completed`, `Failed`, `Interrupted`, `UnknownOutcome`)
     - `error_kind TEXT`, `usage_json TEXT`
  3. `router_events`:
     - `request_id TEXT NOT NULL REFERENCES router_requests(request_id)`
     - `seq INTEGER NOT NULL`
     - `event_type TEXT NOT NULL`, `event_json TEXT NOT NULL`
     - `created_at_utc TEXT NOT NULL`
     - `PRIMARY KEY (request_id, seq)`
  4. `router_ownership`:
     - `service_id TEXT PRIMARY KEY`, `owner_generation INTEGER NOT NULL`, `lease_expires_at_utc TEXT NOT NULL`

### 2. State Machine & Lifecycle phục hồi qua Restart
Thực hiện trạng thái và chuyển đổi theo đúng sơ đồ `wind_agnet_v2.md`:
```text
[*] -> Queued -> Running -> Succeeded
                 Running -> WaitingRetry -> Queued
                 Running -> RecoveryRequired -> Queued | Failed
Queued | WaitingRetry | Running -> Cancelled
Queued | WaitingRetry | Running -> Expired
```

**Quy tắc phục hồi khi Router Service Start (Startup Recovery Sweep):**
1. Tăng `owner_generation` (fencing token).
2. Quét các request có `state = 'Running'`:
   - Chuyển sang `RecoveryRequired`.
   - Đánh dấu attempt đang chạy thành `outcome = 'UnknownOutcome'`.
   - Nếu `committed == 1` (hoặc đã phát tool call): chuyển thành `Failed` với lỗi `InterruptedDuringExecution` (hoặc `ProviderErrorKind::Transient` / `Interrupted`). **Tuyệt đối KHÔNG replay mù hoặc stitch response**.
   - Nếu chưa committed và `deadline_utc` chưa hết: cho phép chuyển về `Queued` để thực hiện lại attempt mới trong thế hệ (generation) mới.
   - Nếu `deadline_utc` đã hết: chuyển `Expired`.
3. Quét các request có `state = 'WaitingRetry'`:
   - Nếu `deadline_utc` đã hết: chuyển `Expired`.
   - Nếu còn deadline: tiếp tục giữ chờ đến `next_eligible_at_utc`.
4. Quét các request `Queued`:
   - Nếu quá deadline: chuyển `Expired`.
5. Fencing check: Attempt thuộc generation cũ không được ghi đè kết quả hay append event cho generation mới.

### 3. Tích hợp SQLite Persistence vào `wind-router`
- Nâng cấp `RouterService` / `RequestRegistry` để sử dụng SQLite store (có thể nhận `PathBuf` hoặc `:memory:` khi chạy unit test).
- Binary `wind-router` mở database tại thư mục cấu hình (ví dụ `$WIND_ROUTER_DB` hoặc `.wind/router.db`).
- Đảm bảo `POST /v1/model-requests`, `GET /v1/model-requests/{id}`, `/events?after_seq=N`, `/cancel` đọc/ghi trực tiếp qua SQLite store.

### 4. Bộ Test Bắt Buộc cho Phase 2 (`tests/router_persistence_and_recovery.rs` hoặc mở rộng contract)
Viết test suite kiểm tra chi tiết các ca phục hồi:
1. **Restart khi Queued**: Request được lưu trên disk; sau khi restart router, request vẫn tồn tại và được xử lý hoàn tất.
2. **Restart khi Succeeded**: Sau khi restart router, query lại request trả ngay kết quả `final_response` đã lưu, không chạy thêm attempt nào.
3. **Restart khi Running (sau commitment)**: Mô phỏng crash khi đang stream (đã committed); sau khi restart, request chuyển thành `Failed` (interrupted), attempt được đánh dấu `UnknownOutcome`, không stitch dữ liệu.
4. **Restart khi WaitingRetry**: Cooldown/retry time được bảo toàn; request không bị mất và tiếp tục khi hết thời gian chờ (hoặc chuyển `Expired` nếu quá deadline).
5. **Cancel qua Restart**: Request đã cancel trước hoặc trong lúc restart vẫn giữ trạng thái `Cancelled`, không thể chuyển thành `Succeeded`.
6. **Replay Event Cursor qua Restart**: Sau khi restart, client reconnect với `after_seq` vẫn đọc được đúng lịch sử event đã commit trong DB.
7. **Bảo mật**: Kiểm tra DB content xác nhận không chứa secret/API key hay reasoning content trong log attempt.

---

## Tiêu chí nghiệm thu Phase 2
1. Code `wind-router` chuyển sang lưu trữ SQLite bền vững, biên dịch không cảnh báo (`cargo clippy -p wind-router`).
2. Toàn bộ các test phục hồi ở mục 4 PASS.
3. Toàn bộ test Phase 1 (`router_contract.rs`) tiếp tục PASS.
4. Toàn bộ `cargo test -p wind-model` tiếp tục PASS (150/150).
5. Báo cáo tổng kết chi tiết cấu trúc bảng, cơ chế recovery và kết quả kiểm thử.

# P02 — Lưu request, attempt, event và phục hồi restart

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi:
`crates/wind-router/src/persistence.rs`, `src/persistence/schema.rs`,
`src/state.rs`. Nguồn: [wind_agnet_v2.md §4](../../../wind_agnet_v2.md),
[ADR-017 §3.3/§6](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md).

Mục tiêu: request không biến mất khi client hoặc router restart; một logical
request chỉ có **một** kết quả cuối được công nhận, kể cả sau crash.

## 1. Schema và state machine

Bốn bảng SQLite (WAL, `synchronous = NORMAL`, foreign keys):

| Bảng | Nội dung |
|---|---|
| `router_requests` | payload phục hồi, trạng thái, deadline, `next_eligible_at_utc`, `owner_generation` (fencing), kết quả cuối |
| `router_attempts` | attempt vật lý: provider/model, `credential_ref` (không bao giờ là secret), outcome, usage |
| `router_events` | log canonical tăng dần theo `seq`; SSE cursor |
| `router_ownership` | lease + owner generation của service |

State machine: `Queued → Running → Succeeded`, `Running → WaitingRetry → Queued`,
`Running → RecoveryRequired → Queued|Failed`, `Queued|WaitingRetry|Running →
Cancelled|Expired|Failed`.

## 2. Bằng chứng phục hồi (12 test)

| # | Kịch bản | Test |
|---|---|---|
| 1 | Restart khi `Queued` → request sống, chạy tiếp | `restart_while_queued_survives_and_completes` |
| 2 | Restart sau `Succeeded` → trả kết quả đã lưu, không attempt mới | `restart_while_succeeded_returns_stored_result_without_new_attempt` |
| 3 | Restart sau commitment → `Failed(StreamInterrupted)`, attempt `UnknownOutcome` | `restart_after_commit_fails_interrupted_and_marks_attempt_unknown` |
| 4 | Restart khi chờ quota → resume đúng `next_eligible_at` | `restart_while_waiting_retry_resumes_after_cooldown` |
| 5 | Quá deadline khi chờ → `Expired` | `waiting_retry_past_deadline_expires_on_recovery` |
| 6 | Cancel khi đang chạy → bền vững qua restart | `cancel_while_running_is_durable_across_restart` |
| 7 | Cancel khi `Queued` → không dispatch sau restart | `cancel_while_queued_survives_restart_without_dispatch` |
| 8 | Event cursor replay sau restart | `event_cursor_replays_committed_history_after_restart` |
| 9 | Attempt log không chứa secret/reasoning | `attempt_log_stores_no_secret_or_reasoning` |
| 10 | Generation cũ không ghi đè/commit | `stale_generation_cannot_write_events_or_commit` |
| 11 | HTTP client replay event sau restart router | `http_client_replays_events_after_router_restart` |
| 12 | Đa tiến trình: kill/restart router thật | `router_phase7_multiprocess.rs` (3 test) |

## 3. Retention (hardening Phase 7)

`RetentionPolicy` (`src/retention.rs`) giới hạn dữ liệu terminal theo tuổi
(`terminal_retention_ms`) và số lượng (`max_terminal_requests`); prune chạy lúc
khởi động, định kỳ (`prune_interval_ms`) và qua `POST /v1/admin/prune` /
`wind router prune`. **Request chưa terminal không bao giờ bị xoá.**
Bằng chứng: `tests/router_retention.rs` (3 test) + `persistence::prune_terminal`.

## 4. Không hứa "provider xử lý đúng một lần"

Sau lỗi mạng/restart, attempt có thể ở trạng thái chưa xác định
(`UnknownOutcome`); hệ thống chỉ bảo đảm **không công nhận hai kết quả cuối** và
ghi rõ attempt chưa xác định (ROUTER-01/ROUTER-08).

## 5. Cách tái lập

```powershell
cargo test -p wind-router --test router_persistence_and_recovery
cargo test -p wind-router --test router_retention
cargo test -p wind-router --test router_phase7_multiprocess
```
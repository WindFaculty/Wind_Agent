# P04 — Điều phối dispatch có chờ (Phase 4)

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi: `crates/wind-router`.
Nguồn: [wind_agnet_v2.md §6](../../../wind_agnet_v2.md), [ADR-017 §3.4/§6](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[.tasks/phase4_task.md](../../../.tasks/phase4_task.md).

Phase 4 bỏ hành vi "duyệt pool một lượt rồi exhausted" và thay bằng **vòng
dispatch có chờ dựa trên trạng thái và thời gian**: phân loại chuẩn hóa mọi
nhóm lỗi, đổi key khi rate limit/auth, retry có backoff+jitter cho lỗi tạm
thời, ngân sách kép (tổng + theo key), hàng đợi có giới hạn, công bằng giữa
session và sleep có thể hủy.

## 1. Bề mặt module

| Tệp | Thay đổi |
|---|---|
| `src/dispatch.rs` | **Mới**: `DispatchPolicy`, bảng phân loại `FailureClass`/`classify_failure`, `transient_delay_ms`, `DispatchScheduler` (fair gate) + `TurnGuard` |
| `src/router.rs` | `run_request` thành vòng dispatch có chờ; `with_dispatch_policy`/`scheduler`; supervisor `ExpiryTimer`; hủy/đợi có thể hủy |
| `src/pool.rs` | `acquire_excluding(...)` để loại key đã tiêu hết ngân sách per-key |
| `src/state.rs` | `RequestScope`, `scope()`, `cancel_token()`, `active_count()`, `submit_bounded()` |
| `src/persistence.rs` | `count_non_terminal()` cho hàng đợi có giới hạn |
| `src/protocol.rs` | `SubmitOutcome::Rejected { reason }` |
| `src/http.rs` | `Rejected` → HTTP 503 `queue_full` |
| `src/lib.rs` | Xuất `dispatch::*`, `RequestScope`; cập nhật tài liệu module |

## 2. Bảng hành vi dispatch chuẩn hóa

`classify_failure(&ProviderError, committed)` ánh xạ taxonomy lỗi đóng băng của
`wind-model` sang 8 hành vi. Không bao giờ đọc payload provider.

| Sự kiện / Lỗi | `FailureClass` | Hành vi |
|---|---|---|
| Rate limit (`429`/quota/overload) | `RateLimit` | `record_rate_limit` cho key **và** quota group; thử key độc lập khác; hết key thì `WaitingRetry` tới `next_eligible_at_utc` nếu còn deadline. Chờ **không** tiêu tốn attempt budget. |
| Lỗi mạng / `5xx` tạm thời | `Transient` | Retry backoff hàm mũ + jitter trong ngân sách attempt/thời gian. |
| Key auth lỗi (`401`/`403`) | `Authentication` | Cách ly (quarantine) key; chuyển key hợp lệ; **không** retry lại key lỗi. |
| Payload sai (`400`) | `InvalidRequest` | Trả lỗi ngay `InvalidRequest`; **không** quay vòng key. |
| Context quá dài | `ContextOverflow` | Trả lỗi ngay để Wind nén/cắt tỉa; **không** quay vòng key. |
| Hủy từ client | `Cancelled` | Terminal `Cancelled`. |
| Lỗi sau commitment | `Committed` | Terminal `Interrupted`; **không** retry, không ghép response. |
| Lỗi request/model không thể sửa | `Fatal` | Terminal; không credential nào cứu được. |

Nhánh `Transient`/`Unknown` còn tôn trọng cờ `retryable` chuẩn tắc: `5xx` bị
đánh dấu non-retryable trở thành `Fatal` (terminal) thay vì retry storm.

Deadline tổng hết được xử lý ở tầng vòng lặp: mọi so sánh `next >= deadline`
đều chuyển `Expired` (xem §5) và `ExpiryTimer` biến `time_budget_ms` thành
`Expired` bền vững.

## 3. Vòng lặp dispatch có chờ

```text
run_request(scope, policy, scheduler):
  loop:
    nếu terminal hoặc now >= deadline -> Expired, dừng
    acquire_turn(session_id)              # slot TRANSPORT, công bằng
    nếu pool:
      excluded = key có per_key >= max_attempts_per_key
      acquire_excluding(model, provider, excluded):
        Acquired   -> giữ lease (credential_ref)
        Unavailable-> finalize failure (hết key / hết ngân sách per-key)
        Wait       -> nhả turn; nếu next >= deadline: (attempt==0 ? RateLimitExhausted : Expired)
                      ngược lại: wait_for_quota -> WaitingRetry -> ngủ tới next (hủy được)
                      -> activate_ready -> Queued -> lặp
    nếu attempt_total >= max_total_attempts -> finalize failure (ngân sách tổng)
    begin_run_scoped(credential_ref)      # MỞ attempt duy nhất tiêu ngân sách
    attempt_total += 1; per_key[key] += 1; arm ExpiryTimer lần đầu
    dispatch = spawn_blocking(backend.run_with_credential)   # worker đồng bộ
    ghi nhận pool (success/rate_limit/auth), NHẢ lease + turn (trước mọi sleep)
    classify:
      Ok            -> finish_success
      Committed     -> finish_failure(Interrupted)
      Cancelled/Invalid/Context/Fatal -> finish_failure ngay
      RateLimit/Auth/Transient:
        delay = Transient ? backoff(attempt, Retry-After as floor) : 0
        schedule_retry(next = now + delay)      # Running -> WaitingRetry, đóng attempt
        nếu next >= deadline -> Expired
        nếu delay > 0 -> sleep_backoff (hủy được)
        activate_ready -> Queued -> lặp
```

Điểm mấu chốt bảo toàn ROUTER-09: **chỉ `begin_run_scoped` tăng
`attempts_count`**. Mọi lần chờ (cooldown/backoff/concurrency) đều không mở
attempt.

## 4. Ngân sách kép & loại key theo per-key

`DispatchPolicy`:

```rust
pub struct DispatchPolicy {
    pub max_total_attempts: u32,     // mặc định 5
    pub max_attempts_per_key: u32,   // mặc định 3
    pub retry: RetryPolicy,          // base 200ms, max 5s
    pub max_transport_slots: usize,  // mặc định 8
    pub max_pending_requests: usize, // mặc định 256
}
```

- `attempt_total` chặn tổng số dispatch vật lý trên mọi key.
- `per_key` đếm số dispatch theo `credential_id`; key đã đạt trần bị đưa vào
  `excluded` và `CredentialPool::acquire_excluding` bỏ qua. Nếu không còn key
  nào, request kết thúc thay vì lặp vô hạn trên một provider không ổn định.
- `submit` kiểm tra `count_non_terminal() >= max_pending_requests` và trả
  `SubmitOutcome::Rejected` (HTTP 503 `queue_full`) trước khi spawn runner.

## 5. Deadline & Retry-After

- Deadline tính từ lúc nhận request (`deadline_utc` lưu trong store), **không
  reset** khi chờ/retry (ROUTER-10).
- `next >= deadline` khi đã dispatch ⇒ `Expired`; khi chưa dispatch lần nào và
  pool chưa thể phục vụ ⇒ `RateLimitExhausted` cụ thể (giữ nguyên hành vi Phase
  3 cho `no_budget_for_cooldown_reports_rate_limit_exhausted`).
- `transient_delay_ms` lấy backoff từ `wind_model::routing::backoff` làm nền và
  coi `Retry-After` của provider là **sàn**, không bao giờ rút ngắn để thử sớm.
  Với rate limit, `Retry-After` do pool áp dụng (`record_rate_limit`, clamp theo
  trần policy `max_rate_limit_cooldown_ms`).

## 6. Công bằng session (Fair gate)

`DispatchScheduler` giữ một `rotation: VecDeque<session_id>` (thứ tự *ít được
phục vụ gần đây nhất* ở đầu) và FIFO ticket mỗi session:

- Session mới có waiter ⇒ đẩy vào **đầu** rotation (chưa được phục vụ).
- Một turn chỉ được cấp cho ticket đầu của session đang ở đầu rotation, và chỉ
  khi còn `in_flight < max_transport_slots`.
- Sau khi phục vụ, session còn waiter bị đẩy về **cuối** rotation.
- Ticket tự gỡ khi waiter bị hủy/abort (`Drop`), nên rotation không kẹt.

Nhờ đó burst 5 request của session 1 không chiếm trọn slot: session 2 đến sau
được phục vụ ngay sau request đang chạy của session 1 (test #7).

## 7. Tách slot chờ vs slot transport

`acquire_turn` trả `TurnGuard` (RAII). Vòng lặp **nhả turn ngay sau khi worker
đồng bộ trả về** và **trước mọi sleep**. Credential `CredentialLease` cũng được
nhả cùng lúc. Do đó:

- Request đang ngủ cooldown/backoff giữ **0 slot** transport/credential.
- Worker transport chưa dọn xong (còn trong `spawn_blocking`) vẫn giữ đúng slot
  cho tới khi `run_with_credential` trả về (test #8).

## 8. Sleep có thể hủy

`wait_for_pool_change` và `sleep_backoff` đều kiểm tra `CancelToken` mỗi ≤25ms/10ms
và thoát ngay; `mark_expired` cũng hủy token nên deadline ngắt được cả khi đang
ngủ. Test #6 hủy request đang chờ cooldown 30s và trạng thái chuyển `Cancelled`
trong dưới 3 giây (thực tế ~25ms).

## 9. Bộ test bắt buộc

`tests/router_dispatch_wait.rs` (10 test):

| # | Kịch bản | Test |
|---|---|---|
| 1 | 429 → đổi key → 429 → chờ → thành công | `rate_limit_switches_key_waits_and_then_succeeds` |
| 2 | 5xx tạm thời retry backoff rồi thành công | `transient_failures_retry_with_backoff_and_succeed` |
| 3 | Payload sai không đổi key | `invalid_payload_fails_without_switching_keys` |
| 4 | Context overflow thất bại ngay | `context_overflow_fails_immediately` |
| 5 | Hết deadline khi đang chờ → Expired | `deadline_expires_while_waiting_for_cooldown` |
| 6 | Cancel ngắt chờ 30s lập tức | `cancel_interrupts_a_cooldown_wait_immediately` |
| 7 | Session fairness | `session_fairness_serves_a_late_session` |
| 8 | Vòng đời slot transport | `transport_slot_is_held_until_the_worker_cleans_up` |
| + | Hàng đợi có giới hạn → 503 | `bounded_queue_rejects_when_saturated` |
| + | Ngân sách per-key dừng provider bất ổn | `per_key_attempt_budget_stops_an_unstable_provider` |

Ngoài ra `src/dispatch.rs` có unit test cho bảng hành vi, sàn `Retry-After` và
vòng quay công bằng.

## 10. Kết quả kiểm thử

```text
cargo test -p wind-router
  src unit tests ........................... 10 passed
  tests/router_contract.rs ................. 8 passed   (Phase 1)
  tests/router_dispatch_wait.rs ............ 10 passed  (Phase 4)
  tests/router_persistence_and_recovery.rs . 11 passed  (Phase 2)
  tests/router_quota_pool.rs ............... 9 passed   (Phase 3)

cargo test -p wind-model ................... 150 passed (90+23+11+2+20+4)
cargo test -p wind-architecture-tests ...... pass
cargo clippy -p wind-router --all-targets -- -D warnings   -> không cảnh báo
```

## 11. Bất biến được giữ

- ROUTER-01/06/08: một logical request một kết quả cuối; lỗi sau commitment
  terminal `Interrupted`; restart không tạo kết quả thứ hai (fencing generation).
- ROUTER-02/05: chỉ tầng service retry; client chỉ reconnect `after_seq`.
- ROUTER-03: chỉ `credential_id`/`quota_group` vào audit/attempt/log.
- ROUTER-07: cancel/expire hiệu lực cả khi queued, chờ quota và streaming.
- ROUTER-09: chờ quota/backoff không mở attempt.
- ROUTER-10: deadline không reset khi chờ/retry.

## 12. Giới hạn & chuyển tiếp Phase 5

- Health/cooldown của pool vẫn **in-memory** một instance; `next_eligible_at_utc`
  bền vững qua SQLite. Phase 7 có thể persist pool state cho đa instance.
- Router retry theo lỗi ở phạm vi **key**; gateway `wind-model` vẫn retry theo
  phạm vi route/provider. Hai tầng khác phạm vi, cần theo dõi trùng lặp event
  lỗi khi Phase 5 tách deadline/stream progress.
- Phase 5 tách timeout (queue/quota/first-event/idle/attempt/deadline) và nhận
  diện tiến độ stream; Phase 6 nối cấu hình operator/credential resolver thật.

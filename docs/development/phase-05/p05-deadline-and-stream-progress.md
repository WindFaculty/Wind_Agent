# P05 — Tách deadline và nhận diện tiến độ stream (Phase 5)

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi: `crates/wind-router`.
Nguồn: [wind_agnet_v2.md §7](../../../wind_agnet_v2.md),
[ADR-017 §5/§6](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[.tasks/phase5_task.md](../../../.tasks/phase5_task.md).

Phase 5 xử lý căn nguyên của `28/49` failure bị cắt ở mốc 120s: **thay một trần
120 giây dùng chung bằng phân tầng 6 giới hạn thời gian**, coi `ReasoningDelta`
là tiến độ hợp lệ, và trả về loại timeout có cấu trúc kèm timestamp thực tế.

## 1. Bề mặt module

| Tệp | Thay đổi |
|---|---|
| `src/timeout.rs` | **Mới**: `TimeoutKind`, `TimeoutProfile`, `TimeoutHierarchy`, `RouterClock`/`RealClock`, `AttemptProgress` (progress tracker), `TimeoutDiagnostics`, `AttemptMonitor`, `viable_attempt_budget`, `is_meaningful_event` |
| `src/router.rs` | Runner dùng phân tầng deadline: queue wait có deadline, pre-attempt feasibility gate, watchdog tiến độ, `finalize_attempt_timeout`, `DispatchCompletion`/`AwaitDispatch`; bỏ `ExpiryTimer` |
| `src/state.rs` | `RequestScope.task_deadline_utc` + `effective_deadline_utc()`, `expire_with(...)` |
| `src/protocol.rs` | `RequestBudget.task_deadline_ms`; `RequestStatusResponse::timeout_diagnostics()` |
| `src/lib.rs` | Xuất `timeout::*`; cập nhật tài liệu module |
| `tests/router_stream_timeouts.rs` | **Mới**: 11 test (6 bắt buộc + task deadline + attempt ceiling + cleanup grace + queue timeout + taxonomy) |

## 2. Phân tầng 6 giới hạn thời gian

`TimeoutHierarchy::resolve(&TimeoutProfile, logical_deadline_utc, task_deadline_utc)`
hợp nhất profile với deadline của request. Deadline hiệu dụng là **sớm hơn** giữa
request budget và task deadline do Wind cấp trên xuống.

| Giới hạn | Trường / cơ chế | Mặc định |
|---|---|---|
| Task deadline | `RequestBudget.task_deadline_ms` (tuỳ chọn) | không đặt |
| Logical request deadline | `RequestBudget.time_budget_ms`, lưu `deadline_utc` khi nhận request, **không reset** | `None` (∞) |
| Attempt timeout | `TimeoutProfile.attempt_timeout_ms`, watchdog | **360 000 ms** |
| First meaningful event timeout | `TimeoutProfile.first_meaningful_event_timeout_ms` | **45 000 ms** |
| Stream idle timeout | `TimeoutProfile.stream_idle_timeout_ms` | **30 000 ms** |
| Transport cleanup grace | `TimeoutProfile.transport_cleanup_grace_ms` | **4 000 ms** |

Điểm mấu chốt:

* Deadline logic bắt đầu **khi service nhận request**, bao phủ queue + quota wait
  + mọi attempt, và không bắt đầu lại sau retry (ROUTER-10). Vòng lặp runner kiểm
  tra deadline ở đầu mỗi vòng, còn `acquire_turn_until` giới hạn cả thời gian
  xếp hàng.
* Attempt timeout **luôn bị chặn** bởi logical deadline: watchdog kiểm tra
  `now_utc >= deadline` trước và trả `LogicalDeadlineExceeded`.
* `min_viable_attempt_budget_ms` (mặc định **500 ms**) chặn attempt vô ích.

## 3. Bộ theo dõi tiến độ stream (`AttemptProgress`)

`RegistryConsumer::on_event` đẩy từng sự kiện canonical vào `AttemptProgress`
trước khi ghi log.

**Là tiến độ hữu ích** (`is_meaningful_event`):

* `ReasoningDelta` — *thinking token được tính là tiến độ dù chưa có text hiển thị*.
* `TextDelta`.
* `ToolCallStarted` / `ToolCallArgumentsDelta` / `ToolCallCompleted`.

**Không là tiến độ**: `Started` (nội bộ), `UsageUpdate`, `Committed`, `Completed`,
`Cancelled`, `Error`; heartbeat/comment SSE keepalive không đi qua tầng canonical
nên cũng không thể reset idle.

Telemetry ghi trên từng attempt (đóng gói trong `TimeoutDiagnostics`):

```
first_byte_at_utc               sự kiện đầu tiên bất kỳ (transport có dữ liệu)
first_meaningful_chunk_at_utc   chunk hữu ích đầu tiên
last_meaningful_chunk_at_utc    chunk hữu ích cuối
max_idle_ms                     khoảng idle lớn nhất (kể cả gap đang diễn ra)
reasoning_chunks_count / content_chunks_count / tool_chunks_count
```

`AttemptMonitor` là watchdog chạy song song dispatch blocking, tick mỗi 10ms, gọi
`AttemptProgress::evaluate` và **hủy `CancelToken`** khi một giới hạn bị vượt.
Guard bị abort khi attempt kết thúc nên không có timer cũ nào bắn sau khi commit.

## 4. Phân loại lỗi timeout có cấu trúc

```rust
pub enum TimeoutKind {
    QueueTimeout,                 // deadline khi đang xếp hàng transport
    QuotaWaitTimeout,             // deadline khi đang chờ quota/cooldown
    FirstMeaningfulEventTimeout,  // có transport nhưng không có chunk hữu ích
    StreamIdleTimeout,            // stream đứng giữa chừng quá idle
    AttemptDurationTimeout,       // một attempt vượt trần attempt
    LogicalDeadlineExceeded,      // hết ngân sách logic (hoặc task deadline)
}
```

`TimeoutDiagnostics::{to_error, from_error}` nhét payload vào
`ProviderError.details_safe["router_timeout"]` (không đổi contract đóng băng của
`wind-model`) và được bề mặt hoá lại qua
`RequestStatusResponse::timeout_diagnostics()`. Lỗi timeout do router tạo có
`retryable = false`.

Commit tương ứng:

* `QueueTimeout` / `QuotaWaitTimeout` / `LogicalDeadlineExceeded` → `Expired`.
* `FirstMeaningfulEventTimeout` / `StreamIdleTimeout` / `AttemptDurationTimeout`
  → `Failed` (terminal, không retry, không ghép stream).

**Nguyên tắc circuit breaker**: timeout cục bộ không bao giờ chạm health
provider/credential. Nhánh chờ quota/queue/deadline dừng ngay, không gọi
`record_rate_limit`/`record_auth_failure`; nhánh stream timeout bỏ qua
`record_pool_failure`. Test #5 xác nhận key không bị cooldown/quarantine và vẫn
được chọn cho request kế tiếp.

## 5. Kiểm tra ngân sách khả thi trước attempt

Trước khi mở attempt vật lý, sau khi đã giữ transport turn + lease:

```text
nếu now + min_viable_attempt_budget_ms > deadline:
    nhả lease + turn
    Expired(LogicalDeadlineExceeded)      # KHÔNG gọi provider
```

Với kịch bản "chờ quota": cooldown 800ms, budget 8s, min_viable 7.5s ⇒ sau khi
thoát cooldown chỉ còn ~7.2s < 7.5s nên router từ chối tạo attempt
(`attempts_count = 0`, `calls = 0`). Hành vi Phase 3
(`no_budget_for_cooldown_reports_rate_limit_exhausted`) được giữ nguyên cho
trường hợp cooldown vượt deadline **trước** attempt đầu tiên.

## 6. Vòng đời dispatch thay đổi

```text
loop:
  terminal? -> dừng
  now >= deadline? -> Expired(LogicalDeadlineExceeded)
  acquire_turn_until(deadline)         # queue timeout
    Granted -> tiếp tục; Deadline -> Expired(QueueTimeout); Cancelled -> dừng
  chọn credential (Acquired | Unavailable | Wait)
    Wait + next >= deadline:
      attempt_total == 0 -> RateLimitExhausted (Phase 3)
      ngược lại         -> Expired(QuotaWaitTimeout)
  viable_attempt_budget? nếu không -> Expired(LogicalDeadlineExceeded)
  begin_run_scoped                      # bước duy nhất tiêu attempt budget
  AttemptProgress + AttemptMonitor
  spawn_blocking(backend.run_with_credential)
  await_dispatch: chờ worker, timeout -> cancel + cleanup grace -> Abandoned
  phân loại:
    Ok                       -> Succeeded
    Err + timed_out          -> Expired/Failed(TimeoutDiagnostics)
    RateLimit/Auth/Transient -> chờ + retry trong deadline
    Fatal/Cancelled/Committed-> terminal
```

`AwaitDispatch` trả `DispatchCompletion::{Finished, WorkerFailed, Abandoned}`.
Worker không dừng trong `transport_cleanup_grace_ms` bị bỏ rơi (slot/lease đã
nhả) và request commit timeout ngay thay vì treo.

## 7. Bộ test `tests/router_stream_timeouts.rs` (11 test)

| # | Kịch bản | Test |
|---|---|---|
| 1 | Reasoning liên tục 130s (đồng hồ tăng tốc), budget đủ → thành công, không cắt ở 120s | `continuous_reasoning_past_the_legacy_120s_cap_completes` |
| 2 | Chỉ heartbeat/Started, không token → `FirstMeaningfulEventTimeout` | `heartbeat_without_progress_triggers_first_meaningful_event_timeout` |
| 3 | Stream phát 5 token rồi đứng → `StreamIdleTimeout` | `stalled_stream_triggers_stream_idle_timeout` |
| 4 | Chờ quota còn < min viable → không attempt, `Expired` | `quota_wait_without_viable_budget_expires_without_an_attempt` |
| 5 | Timeout cục bộ không làm provider outage | `local_timeout_does_not_open_the_provider_circuit` |
| 6 | Timeout giải thích bằng kind + elapsed + telemetry | `timeouts_are_explained_by_kind_and_timestamps` |
| + | Trần attempt dừng stream tiến triển vô hạn | `attempt_ceiling_stops_an_endlessly_progressing_stream` |
| + | Worker phớt lờ cancel bị bỏ sau cleanup grace | `a_worker_that_ignores_cancellation_is_abandoned_after_the_grace` |
| + | Task deadline cấp trên giới hạn attempt dài | `task_deadline_bounds_a_long_running_attempt` |
| + | Request xếp hàng hết deadline → `QueueTimeout` | `queued_request_expires_with_a_queue_timeout` |
| + | Taxonomy đúng 6 loại & phân biệt deadline | `the_timeout_taxonomy_has_exactly_six_kinds` |

Test #1 dùng `AcceleratedClock` (đồng hồ monotonic tăng 1000ms mỗi reasoning
delta) nên mô phỏng **130 giây** reasoning trong ~260ms thực mà vẫn chứng minh
không có trần 120s cứng: `attempt_timeout_ms = 360_000`, `idle = 5_000` (mỗi gap
1s < idle). Nếu tồn tại trần 120s cũ, test sẽ nhận `AttemptDurationTimeout`.

## 8. Kết quả kiểm thử

```text
cargo test -p wind-router
  src unit tests ........................... 18 passed   (10 cũ + 8 timeout)
  tests/router_contract.rs ................. 8 passed    (Phase 1)
  tests/router_dispatch_wait.rs ............ 10 passed   (Phase 4)
  tests/router_persistence_and_recovery.rs . 11 passed   (Phase 2)
  tests/router_quota_pool.rs ............... 9 passed    (Phase 3)
  tests/router_stream_timeouts.rs .......... 11 passed   (Phase 5)

cargo test -p wind-model ................... 150 passed  (90+23+11+2+20+4)
cargo test -p wind-architecture-tests ...... pass
cargo check --workspace .................... sạch
cargo clippy -p wind-router --all-targets -- -D warnings  -> 0 cảnh báo
```

## 9. Bất biến được giữ

- ROUTER-09/10: chờ quota/backoff không mở attempt; deadline bắt đầu khi nhận
  request và không reset khi retry.
- ROUTER-01/06/08: một logical request một kết quả cuối; lỗi sau commitment
  terminal; fencing generation không đổi.
- ROUTER-07: cancel/expire hiệu lực cả khi queued, chờ quota, streaming và cả
  khi worker phớt lờ cancel (abandon sau grace).
- Timeout cục bộ không đụng circuit breaker provider/credential.

## 10. Giới hạn & chuyển tiếp Phase 6

- `RouterClock` hiện tiêm qua `RouterService::with_clock`; production dùng
  `RealClock`. Đây là điểm mở để Phase 7 ghép fake clock toàn cục.
- Gateway `wind-model` vẫn áp `first_token_timeout`/`idle_timeout` riêng; router
  bọc ngoài nên hai tầng có thể cùng hủy — router thắng khi phân loại, không tạo
  event lỗi thứ hai (gateway sở hữu một `Error` mỗi request).
- Phase 6 nối client/CLI hiển thị lý do chờ và `TimeoutKind`; Phase 7 kiểm thử
  đa tiến trình với kill/restart khi đang reasoning dài.

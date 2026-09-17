# P06 — Tích hợp Wind client, CLI và diagnostics (Phase 6)

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi: `crates/wind-router`,
`runtime/wind-runtime`, `apps/cli`, `adapters/wind-adapters` (scenario test).
Nguồn: [wind_agnet_v2.md §8](../../../wind_agnet_v2.md),
[ADR-017 §3.5/§5/§6](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[.tasks/phase6_task.md](../../../.tasks/phase6_task.md).

Phase 6 nối service router (Phase 1–5) vào đường chạy thật của Wind: composition
root chọn `RouterModelPort` thay `GatewayModelPort`, CLI hiển thị tiến độ thân
thiện mà **không rò rỉ secret/reasoning**, thêm lệnh quản trị `wind router`, hỗ
trợ detached execution/reconnect bằng `request_id` + `after_seq`, và báo lỗi cuối
kèm lịch sử attempt đã redacted.

## 1. Bề mặt module

| Tệp | Thay đổi |
|---|---|
| `crates/wind-router/src/progress.rs` | **Mới**: `RouterProgress` (Calling/SwitchingKey/CoolingDown/Receiving/Completed) + `RouterProgressSink` — chỉ chứa `model_id`, `provider_id`, `retry_after_ms`, `RequestState`; không có secret/reasoning |
| `crates/wind-router/src/client.rs` | `RouterModelPort` nhận `with_progress_sink`; `follow` dùng chung cho `stream` và `attach`; progress watcher poll status; `RouterClient::{health_live,health_ready,list_requests}` |
| `crates/wind-router/src/admin.rs` | **Mới**: `RouterAdmin` (blocking) — `health_live/health_ready/list/submit/status/cancel/stream_events`; CLI không cần `tokio` |
| `crates/wind-router/src/report.rs` | **Mới**: `format_redacted_attempt_report(&RequestStatusResponse)` — chỉ provider/model/attempt/elapsed/`message_safe` |
| `crates/wind-router/src/protocol.rs` | `ListRequestsResponse` |
| `crates/wind-router/src/http.rs` | `GET /v1/model-requests?limit=`; `/health/ready` phản ánh store; `http::spawn` (serve nền, trả port thật) |
| `crates/wind-router/src/persistence.rs` / `state.rs` | `list_recent(limit)` |
| `runtime/wind-runtime/src/composition/providers.rs` | `RouterSettings`, `resolve_router_endpoint` (`WIND_ROUTER_URL` / `WIND_ROUTER_ADDR` / `WIND_ROUTER_TOKEN`), inject `RouterModelPort`, giữ đường gateway cũ |
| `runtime/wind-runtime/src/composition/router_service.rs` | **Mới**: `start_scripted_router` cho harness/demo (endpoint loopback ephemeral) |
| `runtime/wind-runtime/src/composition/runtime_builder.rs` | `RuntimeOptions.{router_url,router_token,router_progress}`; env wins theo thứ tự |
| `runtime/wind-runtime/src/lib.rs` / `facade/models.rs` | Re-export bề mặt router; `models.router_backed()/router_base_url()` |
| `apps/cli/src/commands/router.rs` | **Mới**: `wind router status|health|requests|request|cancel` |
| `apps/cli/src/commands/router_progress.rs` | **Mới**: `CliProgressSink` + `render_progress_line/json` |
| `apps/cli/src/lib.rs` / `runtime_support.rs` | Subcommand `Router`; `open_runtime` gắn progress renderer |
| `adapters/.../scripted_scenarios.rs` | Thêm scenario `text-pause` (delta có delay, dùng cho detached test) |

## 2. Chuyển composition root sang router client

`WIND_ROUTER_URL` (URL đầy đủ) ưu tiên hơn `WIND_ROUTER_ADDR` (`host:port` →
`http://host:port`); `WIND_ROUTER_TOKEN` là token local tùy chọn. `RuntimeOptions`
có thể override tường minh (`router_url`/`router_token`/`router_progress`) cho
test và caller nhúng.

```text
providers load -> env endpoint? -> RouterSettings
  Some: AgentRuntime.model = Arc<RouterModelPort>   (HTTP/SSE, không giữ key)
  None: AgentRuntime.model = Arc<GatewayModelPort>  (đường in-process cũ)
```

Gateway in-process **vẫn được dựng** (catalog, access policy, metrics,
`wind models/providers`) để đối chiếu và backward-compat đúng ADR-017. Không có
fallback ngầm: khi đã cấu hình router thì agent chỉ đi router.

## 3. Renderer tiến độ (secret-free)

`RouterModelPort` sinh progress từ những dữ kiện công khai:

* `Calling` — sau khi submit và mỗi khi `attempts_count` tăng.
* `SwitchingKey` — `WaitingRetry` với `next_eligible_at` rất gần (rate limit →
  đổi key), hoặc đổi key sau `WaitingRetry`.
* `CoolingDown{retry_after_ms}` — `WaitingRetry` với cooldown > 1.5 s.
* `Receiving` — chunk hữu ích đầu tiên (`is_meaningful_event`).
* `Completed{state}` — trạng thái terminal.

Renderer CLI ánh xạ 1-1:

```text
Đang gọi KiraAI · scripted/main
Key bị giới hạn; chuyển sang key dự phòng
Các key đang cooldown; thử lại sau 24 giây
Đang nhận phản hồi
Hoàn tất
```

Nguyên tắc bảo mật: progress chỉ mang `model_id`/`provider_id`/`retry_after_ms`/
`state`; CLI in qua `[router]` trên stderr (human) hoặc JSON (`--json`). Test
khẳng định không dòng nào chứa `sk-`, `bearer`, `api_key`, `authorization`,
`secret`.

## 4. Detached execution & reconnect

* Mất kết nối **không** hủy request: router chạy tới deadline và commit kết quả
  vào SQLite (đã có từ Phase 2).
* Client mới dùng `request_id` + `after_seq`: `RouterModelPort::attach` hoặc
  `RouterAdmin::stream_events` replay log SSE từ `after_seq` rồi drain tới
  terminal, **không** submit lại, **không** mở attempt mới (ROUTER-05).
* Cancel là thao tác riêng: `POST /v1/model-requests/{id}/cancel` (CLI
  `wind router cancel <id>`); idempotent, an toàn khi lặp.

## 5. Usage & Redacted Error Report

* Usage: `AttemptRecord`/`ModelResponse.usage` giữ `Option` — token chưa xác
  định vẫn là `null`, không bị biến thành 0 (test `usage_representation_never_invents_zero`
  của `wind-model` tiếp tục PASS).
* Lỗi cuối: `format_redacted_attempt_report` in `state/attempts/committed` +
  từng attempt `provider/model/fallback/committed/elapsed_ms/kind:message_safe`
  + `retry_after_ms`. Không có credential, key hay reasoning.

## 6. Bộ test bắt buộc

`apps/cli/tests/router_cli_integration.rs` (6 test, chạy trên router service thật
in-process, endpoint loopback ephemeral):

| # | Kịch bản | Test |
|---|---|---|
| 1 | End-to-end agent turn qua `WindRuntime` + `RouterModelPort` | `end_to_end_agent_turn_through_router_service` |
| 2 | Tiến độ render đủ 5 thông điệp, sạch secret | `cli_progress_renderer_is_complete_and_secret_free` |
| 2 | Quan sát progress thật trong một turn (Calling/Receiving/Completed) | `router_progress_is_observed_during_a_turn` |
| 3 | Detached: ngắt kết nối, reconnect bằng `request_id`+`after_seq`, không attempt mới | `detached_client_resumes_and_reads_the_final_result` |
| 4 | `wind router status` trả mã 0 + liveness/readiness đúng | `cli_router_status_reports_liveness_and_readiness` |
| 5 | Lỗi sau nhiều attempt có attempt-history redacted | `failed_request_reports_redacted_attempt_history` |

## 7. Kết quả kiểm thử

```text
cargo test -p wind-router ................. 67 passed + 1 doc-test
                                            (unit 18 + contract 8 + dispatch 10
                                            + persistence 11 + quota 9 + timeouts 11)
cargo test -p wind-cli .................... tất cả PASS, gồm 6 test Phase 6
cargo test -p wind-model .................. 150 passed
cargo test -p wind-architecture-tests ..... 6 suite PASS (deps/forbidden/file-size/
                                            module-boundary/public-surface/ai-navigation)
cargo clippy --workspace --all-targets -- -D warnings .... 0 cảnh báo
```

Ghi chú trung thực: `cargo test -p wind-runtime` có **1 test fail có sẵn từ
baseline** — `g04_e2e::e2e_06_cancel_terminates_a_running_process` (kỳ vọng
CANCELLED, nhận Failed "no verification plan"). Đã xác minh bằng worktree sạch
tại `HEAD` (`c52c797`): fail y hệt, không liên quan Phase 6 (test phụ thuộc việc
`powershell Start-Sleep` chạy đủ 30 s trong sandbox của môi trường này). Mọi test
`wind-runtime` khác đều PASS.

## 8. Bất biến được giữ

* ROUTER-02/03/04: chỉ service sở hữu retry; Wind không giữ key; client không
  nâng quyền paid.
* ROUTER-05: reconnect/attach không tạo attempt mới (kiểm chứng bằng
  `attempts_count = 1` sau resume và idempotent replay).
* ROUTER-06/07: lỗi sau commitment terminal; cancel idempotent hiệu lực mọi lúc.
* Bảo mật: không secret/raw reasoning trong event, progress, attempt history hay
  output CLI.

## 9. Giới hạn & chuyển tiếp Phase 7

* Detached test dùng `RouterAdmin::stream_events` (sync) để không kéo `tokio` vào
  test CLI; Phase 7 mở rộng sang kill/restart router đa tiến trình và nhiều Wind
  client đồng thời.
* `RouterClock` vẫn tiêm qua `RouterService::with_clock`; Phase 7 ghép fake clock
  toàn cục cho live smoke/benchmark.
* `resolve_router_endpoint` đọc process env khi `RuntimeOptions.env` là `None`;
  test cô lập env bằng `options.env`/`router_url` tường minh.

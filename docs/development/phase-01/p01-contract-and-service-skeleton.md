# P01 — Hợp đồng Wind–Router và bộ khung service

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi: `crates/wind-router`
(protocol, HTTP/SSE, client), `apps/cli`. Nguồn:
[wind_agnet_v2.md §3](../../../wind_agnet_v2.md),
[ADR-017 §3.2/§3.5](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md).

Phase 1 chuyển router từ in-process thành một service riêng: Wind gửi **một
logical request** qua REST/SSE, chờ kết quả cuối và nhận tiến độ; retry/fallback
chỉ còn một tầng sở hữu (router service).

## 1. Sản phẩm bàn giao

| Tệp | Nội dung |
|---|---|
| `crates/wind-router/src/protocol.rs` | DTO wire (`CreateRequest`, `RequestStatusResponse`, `RequestState`, `RequestBudget`), canonical payload hash, `API_VERSION` |
| `crates/wind-router/src/http.rs` | axum REST/SSE: `POST/GET /v1/model-requests`, `GET …/events?after_seq`, `POST …/cancel`, `/health/live`, `/health/ready` |
| `crates/wind-router/src/client.rs` | `RouterClient` (HTTP/SSE, reconnect `after_seq`) và `RouterModelPort` (`ModelPort`) |
| `crates/wind-router/src/admin.rs` | `RouterAdmin` blocking facade cho CLI |
| `crates/wind-router/src/router.rs` | `RouterService` + `RouterBackend` seam (Phase 1 skeleton) |
| `crates/wind-router/src/ids.rs` | `RouterIdSource` |
| `crates/wind-router/tests/router_contract.rs` | 10 test HTTP/SSE thật |

## 2. Hợp đồng bắt buộc và bằng chứng

| # | Hợp đồng | Test |
|---|---|---|
| 1 | Idempotency: cùng key + payload → cùng request, không attempt mới | `idempotent_submit_replays_without_a_second_attempt` |
| 2 | Cùng key khác payload → `409 Conflict` | `same_key_different_payload_is_a_conflict` |
| 3 | Ngắt SSE rồi reconnect `after_seq` → không attempt mới | `reconnect_resumes_from_after_seq_without_a_new_attempt` |
| 4 | Text/reasoning/tool-call fragments bảo toàn qua serialization | `wire_protocol_preserves_text_reasoning_and_tool_fragments` |
| 5 | Cancel idempotent, terminal `Cancelled` | `cancel_transitions_to_cancelled_and_ends_the_stream` |
| 6 | Local token gate cho `/v1/*` | `local_token_is_required_for_v1_endpoints` |
| 7 | `RouterModelPort` chạy trọn logical request | `router_model_port_runs_a_logical_request_end_to_end` |
| 8 | Ctrl+C/cancel forwarding từ client | `router_model_port_forwards_cancellation_to_the_service` |
| 9 | Version handshake `GET /v1/meta` | `meta_and_metrics_expose_version_and_counters` |
| 10 | Client version lệch → `426` trước auth | `a_mismatched_api_version_is_rejected_with_426` |

## 3. Nghiệm thu Phase 1

- CLI gọi model thành công qua process router riêng với backend scripted offline
  (`apps/cli/tests/router_cli_integration.rs`); production dùng provider thật qua
  `WIND_ROUTER_CONFIG` (Phase 7).
- **Không cần provider key trong process Wind**: `RouterModelPort` không giữ
  credential; credential resolver chỉ nằm phía service (ROUTER-03).
- Mặc định bind loopback; non-loopback bắt buộc token (fail-closed,
  `validate_bind_security`).

## 4. Cách tái lập

```powershell
cargo test -p wind-router --test router_contract
cargo test -p wind-cli --test router_cli_integration
```
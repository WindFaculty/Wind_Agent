# G03 test report — Model Gateway và Chat đơn Agent

Trạng thái: **PASS** (284 test, 0 suite fail; 1 ignored là live smoke chạy riêng và đã PASS).
Ngày: 2026-09-12.
Environment: Windows x86_64, rustc/cargo 1.97.1, dependencies offline.
Commit nền: `03b8385` (G02); commit G03 được pin trong `evidence/g03/run.json`
bởi commit tài liệu kế tiếp.

Evidence: [`evidence/g03/`](../../../evidence/g03/README.md).

## 1. Phạm vi đã triển khai

| Work package | Sản phẩm |
|---|---|
| G03-00 | `wind-contracts::model` — canonical request/response/stream/tool-call/usage/error; `schemas/model-protocol.schema.json` |
| G03-01 | `wind-model-catalog` — Provider/ProviderInstance/Model/ModelAlias, capability tri-state |
| G03-02 | `wind-secrets` — SecretStore trait, Windows Credential Manager, env backend, SecretValue zeroize + redaction |
| G03-03 | Catalog tĩnh OpenRouter/scripted + pricing có provenance (UNKNOWN khi chưa xác minh) |
| G03-04 | `wind-providers::scripted` — 15 scenario deterministic + sequence adapter cho retry/fallback |
| G03-05 | `wind-model-gateway::service` — pipeline validate → resolve → capability → budget → options → concurrency → credential → adapter → normalize → usage |
| G03-06 | `wind-context-core` + `wind-instruction-runtime` — instruction order, trust boundary, token budget B1/B2/B3 |
| G03-07 | `wind-agent-runtime` — DIRECT state machine, TX ngắn, reconcile INTERRUPTED |
| G03-08/09/10 | SSE assembler, commitment tracker, retry/fallback bounded, cancel/timeout, bounded channel |
| G03-11 | Migration 0003 + repository model_requests/model_usage/turn_messages/model_tool_calls |
| G03-12 | `wind-providers::openrouter` — live MVP adapter (SSE, usage/cost, reasoning tách, tool fragment) |
| G03-13 | CLI `chat`, `run`, `cancel`, `models`, `providers`, `usage` |
| G03-14 | Contract/secret/provider/gateway/context/agent/E2E/crash tests |
| G03-15 | Evidence + verdict |

## 2. Kết quả kiểm thử

```text
cargo test --workspace --locked --all-features   -> 284 passed, 0 failed, 1 ignored (test-run.txt)
cargo clippy --workspace --all-targets --all-features -- -D warnings -> clean
cargo fmt --all -- --check                   -> clean
wind schema check --dir schemas              -> 6 artifacts match canonical generation
wind deps check                              -> 19 packages; no forbidden dependency or cycle
cargo test -p wind-cli --test g03_live_smoke -- --ignored -> PASS (OpenRouter gpt-4o-mini;
    usage/cost/history persist; thiếu key -> fail BLOCKED)
```

## 3. Ma trận acceptance (g03.md §64–§71)

| # | Kịch bản | Kết quả | Bằng chứng |
|---|---|---|---|
| 01 | Chat cơ bản: turn → context → gateway → stream → persist response/usage; restart giữ history | PASS | `g03_chat.rs::g03_basic_chat_persists_history_usage_and_survives_restart`; demo `demo-run.txt` |
| 02 | Cancellation: provider abort, buffer/task release, turn CANCELLED, không còn delta | PASS | `g03_cancellation_stops_the_stream_and_leaves_a_usable_session`; `demo-run.txt` (exit 12) |
| 03 | Timeout: request kết thúc, turn không treo WAITING_MODEL, resource release | PASS | `g03_timeout_terminates_without_hanging`, `timeout_terminates_and_releases_the_worker` |
| 04 | Capability rejection trước dispatch (network calls = 0) | PASS | `gateway_pipeline.rs::capability_rejection_happens_before_any_provider_call` (adapter call count = 0) |
| 05 | Không stitch hai provider stream sau commitment | PASS | `failure_after_commitment_is_not_stitched_with_a_fallback` (adapter call count = 1) |
| 06 | Fallback trước commitment, chỉ một logical stream commit | PASS | `fallback_before_commitment_uses_candidate_once` |
| 07 | Secret isolation: 0 plaintext trong context/event/log/DB/CLI/artifact | PASS | `secret-scan.txt`, `g03_secret_isolation_no_plaintext_credential_in_db_or_events`, `live-smoke.txt` |
| 08 | ToolCall normalize/persist/display, executed tool count = 0 | PASS | `g03_tool_calls_are_normalized_persisted_and_not_executed`, `tool_calls_are_normalized_and_not_dispatched` |
| 09 | Bounded concurrency khi adapter bỏ qua cancellation; fallback khác protocol không nhận provider options của primary | PASS | `non_cooperative_adapter_cannot_exceed_bounded_concurrency`, `fallback_with_mismatched_provider_options_is_rejected` |

## 4. Fault/commitment/crash matrix

| Ca | Test |
|---|---|
| F1 network unavailable | `connection-reset` scenario → `Connection` retryable, runtime responsive |
| F2 provider hangs | `timeout_*` → `Timeout`, worker release < 5 s; `non_cooperative_adapter_cannot_exceed_bounded_concurrency` giữ permit tới khi worker kết thúc |
| F3 malformed stream | `malformed` scenario → canonical `MALFORMED_RESPONSE`, no panic |
| F4 connection closes giữa stream | `interrupt-after-text` → committed=true, `STREAM_INTERRUPTED`, không fallback |
| F5 cancellation race | cancel ở before/during stream → đúng một terminal state (`finish_state` conditional); `g03_cancellation_*`, `cancel_turn` tests |
| C1–C4 commitment | `gateway_pipeline.rs` fallback/no-stitch + assembler unit tests |
| Crash A (sau request, trước dispatch) | `g03_crash_a_after_request_persisted_before_dispatch` |
| Crash B (đang stream) | `g03_crash_b_after_first_model_token` |
| Crash C (provider xong, trước commit) | `g03_crash_c_after_provider_completed_before_commit` |

Sau cả ba crash: restart báo `interrupted_requests >= 1`, event `model.request.interrupted`,
không có assistant message giả, request không bao giờ được fabricate `COMPLETED`.

## 5. Context budget matrix

| Ca | Test |
|---|---|
| B1 trong budget → dispatch | `wind-context-core::b1_within_budget_dispatches` |
| B2 vượt limit → reject hoặc drop-oldest deterministic | `b2_over_budget_rejects_or_drops_deterministically` |
| B3 context limit UNKNOWN → không đoán | `b3_unknown_limit_is_rejected_not_guessed` |
| Trust boundary: dữ liệu hội thoại không nâng thành system | `system_role_cannot_be_produced_from_history` |

## 6. Provider contract matrix (§56)

Chạy qua scripted adapter (`wind-providers/tests/scripted_matrix.rs`) và live smoke:

```text
Text:       simple completion, empty response, unicode, multiple chunks      PASS
Streaming:  single/multiple chunk, split line (SSE buffer), early EOF,        PASS
            duplicate chunk, malformed chunk
Usage:      complete, partial (missing = UNKNOWN, không zero)                 PASS
Error:      connection reset, timeout, rate limit, malformed, interrupt       PASS
Cancellation: cancel before first token, cancel mid-stream                     PASS
Tool-call:  complete call, fragmented arguments, invalid JSON, unknown tool,  PASS
            multiple calls (scripted + assembler)
```

## 7. Chưa chạy / giới hạn

- Live smoke G03 chạy text + usage/cost + history persist; tool-call/reasoning live đã có ở SP-06.
  Khi thiếu key, smoke fail với `BLOCKED` (không silent-pass).
- Adapter hỏng hoàn toàn (treo vĩnh viễn) giữ concurrency permit vĩnh viễn; bound vẫn đúng nhưng
  slot không được thu hồi. Hành vi này chủ đích (fail-closed) và được ghi trong evidence README.
- Rate limit 429/quota live chưa kích hoạt (scripted đã phủ error mapping).
- OS credential store (`secret://`) chưa có test tự động put/delete (thao tác ghi vào
  Credential Manager của máy); đường `env://` được dùng cho CI/live smoke.
- `wind-doctor` kiểm tra provider config/credential ở mức reference, không in giá trị.

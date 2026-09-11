# G03 evidence

Bộ evidence cho **G03 — Model Gateway và Chat đơn Agent**.

Chạy lại toàn bộ:

```powershell
cargo test --workspace --locked --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo run -p wind-cli -- schema check --dir schemas
cargo run -p wind-cli -- deps check
$env:OPENROUTER_API_KEY = "<key>"
cargo test -p wind-cli --test g03_live_smoke -- --ignored --nocapture
```

| File | Nội dung |
|---|---|
| `run.json` | Tổng hợp: môi trường, commit nền, 284 test pass/0 fail, trạng thái live smoke và secret scan |
| `test-run.txt` | Toàn bộ output `cargo test --workspace --all-features` |
| `demo-run.txt` | Demo G03 end-to-end bằng CLI trên workspace scripted (chat, models, providers, usage, history, cancel, restart) |
| `demo.json` | Tóm tắt demo (session, secret scan) |
| `secret-scan.txt` | Quét DB bytes / event JSON / providers view / toàn bộ log demo cho fake key: 0 xuất hiện |
| `live-smoke.txt` | Live smoke OpenRouter `openai/gpt-4o-mini` (key đã redact): text stream + commitment + usage/cost/history persist; kèm nhánh BLOCKED khi thiếu key |

## Map claim → test

| Claim / invariant | Test |
|---|---|
| Canonical request/response/tool-call/usage/error + unknown finish reason + unknown metadata | `crates/wind-contracts/tests/model_contract.rs` |
| Schema artifacts không drift (kể cả `model-protocol.schema.json`) | `crates/wind-contracts/tests/schema_drift.rs` |
| Capability gate chặn trước network (provider call = 0) | `crates/wind-model-gateway/tests/gateway_pipeline.rs::capability_rejection_happens_before_any_provider_call` |
| Provider options lạ bị reject, option biết thì validate | `model_contract.rs`, `gateway_pipeline.rs::unknown_provider_option_is_rejected_before_dispatch` |
| Budget output/input reject trước dispatch | `gateway_pipeline.rs::output_budget_is_rejected_before_dispatch`, `wind-app/tests/g03_chat.rs::g03_budget_rejection_happens_before_dispatch` |
| Streaming + bounded buffer + usage reconcile | `gateway_pipeline.rs::success_path_commits_once_and_reconciles_usage`, `bounded_buffers_do_not_lose_events_with_a_slow_consumer`, `partial_usage_is_never_zero_filled` |
| Retry bounded trước commitment | `gateway_pipeline.rs::retry_before_commitment_is_bounded_and_can_succeed` |
| Fallback chỉ trước commitment; không stitch sau commitment | `gateway_pipeline.rs::fallback_before_commitment_uses_candidate_once`, `failure_after_commitment_is_not_stitched_with_a_fallback` |
| Cancellation dừng transport + release worker | `gateway_pipeline.rs::cancellation_aborts_the_provider_stream`, `wind-app/tests/g03_chat.rs::g03_cancellation_stops_the_stream_and_leaves_a_usable_session` |
| Timeout không treo runtime | `gateway_pipeline.rs::timeout_terminates_and_releases_the_worker`, `g03_chat.rs::g03_timeout_terminates_without_hanging` |
| Concurrency bounded, không fan-out vô hạn | `gateway_pipeline.rs::concurrency_limit_does_not_spawn_unbounded_requests`, `non_cooperative_adapter_cannot_exceed_bounded_concurrency` (adapter cố tình bỏ qua CancelToken; permit chỉ được trả sau khi worker thực sự kết thúc) |
| Fallback chỉ nhận provider options đúng protocol | `gateway_pipeline.rs::fallback_with_mismatched_provider_options_is_rejected` |
| ToolCall normalize/persist/display nhưng KHÔNG execute | `gateway_pipeline.rs::tool_calls_are_normalized_and_not_dispatched`, `g03_chat.rs::g03_tool_calls_are_normalized_persisted_and_not_executed` |
| Secret isolation: không plaintext trong config/DB/event/context/CLI | `crates/wind-secrets` unit tests, `g03_chat.rs::g03_secret_isolation_no_plaintext_credential_in_db_or_events`, `secret-scan.txt`, `live-smoke.txt` |
| Instruction order + trust boundary + token budget (B1/B2/B3) | `crates/wind-context-core` unit tests, `crates/wind-instruction-runtime` unit tests |
| Direct turn lifecycle COMPLETED/FAILED/CANCELLED + persistence + history restart | `wind-app/tests/g03_chat.rs`, `apps/cli/tests/g03_cli.rs` |
| Crash A/B/C: không hoàn thành ảo, reconcile INTERRUPTED sau restart | `apps/cli/tests/g03_cli.rs::g03_crash_*`, `g03_chat.rs::g03_recovery_interrupts_inflight_model_requests` |
| Runtime không giữ SQLite transaction trong lúc stream | `g03_chat.rs::g03_runtime_is_responsive_while_no_requests_are_active` |
| G02 regression (durability, idempotency, event sequence, artifacts, backup) | `wind-app/tests/durable_runtime.rs`, `wind-storage/tests/*`, `apps/cli/tests/crash_recovery.rs`, `session_cli.rs` chạy trong `test-run.txt` |
| CLI chat/run/cancel/models/providers/usage | `apps/cli/tests/g03_cli.rs` |
| Live provider MVP (text stream, commitment, usage/cost) | `live-smoke.txt` (một request nhỏ, key redact) |

## Giới hạn đã ghi nhận

- Live smoke G03 chạy **text stream + usage/cost + history persist**; tool-call và reasoning trên
  provider thật đã được chứng minh ở SP-06 (`docs/architecture/spikes/SP-06-provider.md`) và được
  phủ offline bằng scripted adapter.
- Thiếu `OPENROUTER_API_KEY` thì live smoke **fail với thông báo `BLOCKED`**, không silent-pass
  (xem `live-smoke.txt`).
- Adapter không hợp tác cancellation: gateway giữ concurrency permit tới khi provider worker
  thực sự kết thúc (reaper thread). Adapter hỏng hoàn toàn (treo vĩnh viễn) sẽ giữ permit vĩnh
  viễn thay vì cho phép vượt bound — bound vẫn đúng, đổi lại slot bị mất cho tới khi process dừng.
- `credential_ref = secret://...` dùng Windows Credential Manager: adapter đã implement nhưng
  evidence tự động dùng `env://` (CI/live smoke); đường OS store cần thao tác put/delete thủ công
  nên không đưa vào test tự động.
- OpenRouter cancel API riêng chưa dùng; cancel hiện drop kết nối (đã đo <1 ms ở SP-06).
- `model-protocol.schema.json` là tài liệu schema của protocol; validator provider body đầy đủ
  thuộc G04/G08 khi có thêm provider.

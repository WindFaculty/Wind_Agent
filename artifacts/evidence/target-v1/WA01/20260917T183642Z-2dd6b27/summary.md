# WA01 B04 — Một tầng retry khi router bật: FIXED (evidence PASS)

Run: `20260917T183642Z-2dd6b27`. Revision nguồn: `2dd6b27` + working tree (xem `manifest.json`).

## Vấn đề

`crates/wind-router/src/production.rs` dựng gateway nhúng (`ModelGatewayService`) với `RetryPolicy` lấy từ `gateway.retry_*`, còn router có vòng retry riêng (`max_total_attempts`, `max_attempts_per_key`, `schedule_retry`). Một router attempt vì thế có thể mở nhiều physical attempt bên trong gateway → vượt budget.

Đo trực tiếp (đặt tạm `max_attempts = 2`): router budget `max_total_attempts = 2` nhưng `status.attempts` ghi **3** physical attempt (stream 1 retry nội bộ, stream 2 không).

## Fix (ADR-017 §3.5(4), ADR-018 §3.1)

- Gateway dưới router cố định `retry.max_attempts = 1`, `fallback_enabled = false` — router sở hữu physical retry/fallback/health/cooldown.
- `validate_config` **từ chối** `gateway.retry_max_attempts > 1`, `gateway.retry_base_backoff_ms`, `gateway.retry_max_backoff_ms`, `gateway.fallback_enabled = true` (không bỏ qua im lặng); giá trị `retry_max_attempts = 1` được chấp nhận.
- Cập nhật module doc `router.rs` và `docs/operations/router_configuration.md` (bỏ tuyên bố "provider fallback vẫn nằm trong gateway").

Retry của router vẫn dùng `service.dispatch.retry_*` (đã có trong fixture `fixtures/router_live_smoke/router.json`).

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| `router_backed_gateway_opens_exactly_the_router_attempt_budget` | router budget 2 → đúng 2 physical attempt; trước fix là 3 | `logs/b04-router-suites.log` |
| Validation gateway retry/fallback | 3/3 case bị từ chối, `retry_max_attempts=1` hợp lệ | `logs/b04-router-suites.log` |
| Toàn bộ `cargo test -p wind-router` | PASS (23+10+10+11+19+3+9+3+11+1); live smoke ignored đúng nhãn | `logs/b04-router-suites.log` |
| ADR-017 phase7 integration + multiprocess | PASS 19/19 + 3/3 | `logs/b04-router-suites.log`, `logs/router-restart.json` |
| `scripts/check.ps1` | PASS | `logs/check-b04.log` |

## Unknown còn lại

`gateway.router_max_total_attempts` / `router_max_provider_switches` / `router_max_model_switches` nay không tác dụng khi gateway chỉ mở một attempt và không fallback; config budget chuẩn là `service.dispatch.*` (đã ghi chú trong `docs/operations/router_configuration.md`).

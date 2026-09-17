# WA01 B05 — Một authority provider health: FIXED (evidence PASS)

Run: `20260917T184643Z-fbdb428`. Revision nguồn: `fbdb428` + working tree (xem `manifest.json`).

## Quyết định (ADR-018 §8.2)

| Vai trò | Trước | Sau |
|---|---|---|
| Router-backed | Router dùng `InMemoryProviderHealthStore`; runtime vẫn mở `SQLite` — hai store, health mất khi router restart | Router mở SQLite riêng `<thư-mục-WIND_ROUTER_DB>/provider_health.db`, là **writer duy nhất**; runtime không mở store cạnh tranh |
| In-process legacy | Runtime SQLite như cũ | Giữ nguyên `SQLite` dưới `.wind/state/provider_health.db` (authority duy nhất khi không router) |
| Store không mở được | fail qua in-memory | Degrade có log, không chặn startup |

Migration/rollback: không đổi schema; xóa `provider_health.db` cạnh router = reset health về healthy.

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| `provider_health_is_durable_in_the_service_store` | rate-limit → store router ghi `RateLimited` + `cooldown_until_ms` | `logs/b05-targeted-suites.log` |
| `provider_health_store_follows_the_active_route` | in-process tạo `.wind/state/provider_health.db`; router-backed không tạo | `logs/b05-targeted-suites.log` |
| `wind-adapters --lib providers::health_store` | unit test SQLite (cooldown, half-open, đa tiến trình) PASS | `logs/b05-targeted-suites.log` |
| `cargo test -p wind-router` + `-p wind-runtime` | PASS toàn bộ | `logs/b05-targeted-suites.log` |
| `scripts/check.ps1` | PASS | `logs/check-b05.log` |

## Unknown còn lại

Chưa có metric riêng cho `provider.health.store_unavailable` (hiện chỉ có log cảnh báo).

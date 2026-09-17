# WA01 B09 — Baseline binary `wind-router`: PASS (evidence có run thật)

Run: `20260917T185825Z-1ba0d56`. Revision nguồn: `1ba0d56` + working tree (xem `manifest.json`).

## Test mới

`router_binary_baseline::router_binary_baseline_health_metrics_prune_and_restart` chạy **binary `wind-router` thật** với production config (scripted protocol, `terminal_retention_ms = 1`) và ghi report JSON:

| Bề mặt | Kết quả đo |
|---|---|
| `/health/live`, `/health/ready` | `true`, `true` |
| `/v1/meta` | `api_version=1`, `service_version=0.1.0` |
| `/metrics` | `wind_router_requests_total{submitted=2,succeeded=2,...}`, `wind_router_attempts_total{opened=2}` |
| `/v1/admin/prune` | xoá `2` logical request terminal; `list` rỗng sau prune |
| Kill/restart sweep | process restart → `ready=true`; request đã prune không hồi sinh; metrics vẫn phục vụ; request mới `Succeeded` |

Report: `logs/router-binary-baseline.json` (sinh qua `WIND_BASELINE_REPORT`).

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| Baseline binary (test + JSON) | PASS | `logs/b09-binary-baseline.log`, `logs/router-binary-baseline.json` |
| `cargo test -p wind-router` | PASS toàn bộ | `logs/b09-router-suite.log` |
| `scripts/check.ps1` | PASS | `logs/check-b09.log` |

## Findings / Unknown

- F-B09-1 (low): `wind-router` chưa có graceful shutdown (ghi nhận từ P1 inventory §1) — ngoài phạm vi B09, owner vận hành WA10.
- B08 (live-provider suite) vẫn NOT_RUN vì thiếu credential.

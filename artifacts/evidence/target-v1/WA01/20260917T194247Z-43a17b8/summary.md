# WA01 B08 — Live-provider suites: PASS (có grant)

Run: `20260917T194247Z-43a17b8`. Revision nguồn: `43a17b8`. Grant: `OPENROUTER_API_KEY` từ biến môi trường; model `openrouter/stealth/union-alpha` (free stealth trên OpenRouter).

## Kết quả

| Suite | Kết quả | Số liệu |
|---|---|---|
| `wind-cli --test g03_live_smoke` | **PASS** | 1 request thật; session durable `messages=3`; `usage_totals.requests=1`, input/output tokens > 0, `cost_usd=0.0`; credential không lộ trong output |
| `wind-router --test router_live_smoke` (script `scripts/router-live-smoke.ps1`) | **PASS** | 8/8 task `Succeeded`, `rewards=8`, `attempts=8` (1 physical attempt/task), `usage_known=8/8`, `cost_usd=0.0`, metrics `submitted=8`/`succeeded=8` |

- Usage lấy từ provider (`cost_source=openrouter-usage`); không có trường hợp thiếu dữ liệu phải ghi `unknown`.
- `WIND_LIVE_MODEL` được set tường minh; mặc định cũ (`openai/gpt-4o-mini`) không dùng.
- Binary/config/dataset hash nằm trong `router-live-report.json` + `router-live-environment.txt`.

## Evidence

| File | Ghi chú |
|---|---|
| `live-smoke/g03-live-smoke.log` | log CLI live smoke (1 passed, model + cost) |
| `live-smoke/router-live-report.json` | report 8 task + metrics + hash |
| `live-smoke/router-live-environment.txt` | git HEAD/rustc/OS/hash binary-config-dataset |
| `evidence/router-live-smoke/20260917T194159Z/` | evidence gốc do script phase-7 sinh |

## Trạng thái backlog

B08 chuyển **BLOCKED → PASS**. Điều kiện tái lập: có `OPENROUTER_API_KEY` (grant), network, model free; lệnh:

```powershell
$env:WIND_LIVE_MODEL="openrouter/stealth/union-alpha"
cargo test -p wind-cli --test g03_live_smoke --locked -- --ignored --nocapture
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/router-live-smoke.ps1
```

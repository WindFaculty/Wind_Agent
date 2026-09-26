# Router live smoke / benchmark harness

Harness kiểm chứng tích hợp **thật** (provider thật, process `wind-router` thật)
cho ADR-017 Phase 7. Không chạy trong CI: CI cấm provider credential
(`ci-offline-secrets`). Deterministic + multi-process tests vẫn là gate chính;
harness này xác nhận tích hợp production và thu thập số liệu vận hành.

## 1. Khi nào dùng

- Sau khi đổi provider adapter, credential pool, timeout/dispatch profile hoặc
  retention.
- Trước khi cắt mặc định Wind sang router service (`WIND_ROUTER_URL`).
- Khi cần số liệu attempts/usage/timeout trên model thật để đối chiếu.

## 2. Điều kiện

- `OPENROUTER_API_KEY` (chỉ dùng model free trong catalog; không dispatch route
  paid — cost policy vẫn `free_only`).
- Mạng ra `https://openrouter.ai/api/v1`.
- Model/dataset cố định:
  - `fixtures/router_live_smoke/router.json` — cấu hình service (provider, pool,
    timeout, retention; secret là `env://OPENROUTER_API_KEY`).
  - `fixtures/router_live_smoke/dataset.json` — 8 task chẩn đoán (short,
    reasoning, long, structured, code) + `expect` để tính reward.

## 3. Chạy

```powershell
$env:OPENROUTER_API_KEY="…"
pwsh -File scripts/router-live-smoke.ps1
# hoặc chạy trực tiếp:
cargo test -p wind-router --test router_live_smoke -- --ignored --nocapture
```

Script build `wind-router` (debug), chạy test harness (spawn binary thật, 2
worker, submit dataset qua REST/SSE), rồi ghi evidence vào
`evidence/router-live-smoke/<utc>/`:

| Tệp | Nội dung |
|---|---|
| `evidence/router-live-smoke/<utc>/report.json` | dataset/config/binary SHA-256, service version, per-task state/elapsed/attempts/reward/usage, router metrics text |
| `evidence/router-live-smoke/<utc>/environment.txt` | git HEAD, rustc, OS, SHA-256 binary/config/dataset |

## 4. Kết quả ghi nhận (2026-09-17)

Có **hai** run evidence. Số liệu lấy từ `report.json` của từng run, không suy:

Run `evidence/router-live-smoke/20260917T093844Z` — có nhánh phục hồi:

```text
model        openrouter/stealth/union-alpha (free)
workers      2
tasks        8/8 Succeeded, rewards 8/8
attempts     10 (t04-reasoning cần 3 attempt: 429 → cooldown/key switch → thành công)
usage        8/8 có usage (input/output tokens), 0 unknown
cost         $0.00 (free tier)
```

Run `evidence/router-live-smoke/20260917T194159Z` — không gặp 429:

```text
model        openrouter/stealth/union-alpha (free)
workers      2
tasks        8/8 Succeeded, rewards 8/8
attempts     8 (mọi task 1 attempt)
usage        8/8 có usage, 0 unknown
```

Hai run cùng model và cùng dataset, chỉ khác ở chỗ provider có trả 429 hay không. Đó
là lý do run thứ nhất đáng giữ: nó là bằng chứng rằng đường cooldown + key switch
thật sự chạy, không chỉ tồn tại trên giấy.

## 5. Diễn giải

- Đây là smoke tích hợp, **không phải bảng điểm benchmark**: kết quả model không
  quyết định nghiệm thu router. Router đúng phải phục hồi, đổi key, chờ cooldown
  và báo lỗi chính xác ngay cả khi model giải sai.
- `reward` chỉ là khớp `expect` (chẩn đoán), không dùng để so sánh model.
- Muốn đổi model/dataset: cập nhật hai fixture (giữ model trong catalog, còn
  pricing evidence hợp lệ) rồi chạy lại; SHA-256 trong evidence sẽ đổi theo.

## 6. Xử lý lỗi thường gặp

| Triệu chứng | Nguyên nhân | Xử lý |
|---|---|---|
| `OPENROUTER_API_KEY is required` | Thiếu env | Đặt biến rồi chạy lại |
| `wind-router never became ready` | Bind/DB lỗi khi khởi động | Chạy binary trực tiếp với cùng env để xem log |
| Nhiều task `Failed` với `ModelNotFound` | Model free bị delist/đổi tên | Cập nhật `fixtures/router_live_smoke/router.json` + `fixtures/router_live_smoke/dataset.json` sang model free còn trong catalog |
| `Unauthorized` | Token không khớp giữa script và client | Xem `WIND_ROUTER_TOKEN` trong tiến trình test |

# WA01 B07/B08 — Blockers (không đóng bằng cách bỏ qua)

Run tổng hợp WA01. Hai mục dưới đây **không** được coi là đã xử lý.

## B07 — Disk quota/space (S15) — UNKNOWN

- Trạng thái: **UNKNOWN** (giữ nguyên nhãn; không suy diễn an toàn từ việc thiếu test).
- Owner: **WA10** (phối hợp WA04/WA06); phạm vi WA01 không triển khai.
- Bằng chứng hiện có: claim-evidence C11 (`UNKNOWN: disk quota/space — không có test`) và acceptance-matrix S15.
- Cách xác minh khi WA10 nhận: fault test ghi hết disk/quota (artifact + tool) trả lý do hữu hạn, artifact/tool không hỏng state; lưu DB snapshot + lý do typed.
- Không có test nào trong repo hiện tại phủ hết disk/quota cho artifact/tool (không tìm thấy runner tương ứng).

## B08 — Live-provider suites — BLOCKED (thiếu credential/grant)

- Trạng thái: **NOT_RUN / BLOCKED**.
- Owner: WA01/WA10 khi có grant.
- Lệnh cần chạy khi có `OPENROUTER_API_KEY` + network + ngân sách:

```powershell
cargo test -p wind-cli --test g03_live_smoke --locked -- --ignored --nocapture
cargo test -p wind-router --test router_live_smoke --locked -- --ignored --nocapture
```

- Bằng chứng NOT_RUN: `logs/b08-live-provider-not-run.log` (2 test `ignored` với lý do thiếu `OPENROUTER_API_KEY`).
- Khi chạy: ghi usage thật; dữ liệu thiếu phải giữ `unknown` (không bịa số), kèm artifact log.

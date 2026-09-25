# Crash injection points

Dùng cho UC-07, SP-03, SP-04. Mỗi điểm có kill signal cứng (Process.Kill) không
cleanup để mô phỏng process crash.

| Point | Thời điểm kill | Kỳ vọng sau reopen |
|---|---|---|
| C1 | Trong transaction, trước commit (state+event) | Không có mutation nào; sequence không nhảy |
| C2 | Sau commit state+event, trước publish subscriber | State và event cùng có; subscriber đọc bù được |
| C3 | Sau `temp write + flush`, trước `rename` (artifact) | Không có file finalize; temp thuộc vùng dọn an toàn |
| C4 | Sau `rename`, trước khi commit metadata (artifact) | File tồn tại nhưng metadata trừ tới nó; orphan scanner xử lý |
| C5 | Sau khi persist operation=dispatching, trước dispatch thật | Attempt là UNKNOWN/DISPATCHING; reconcile trước khi retry |
| C6 | Sau side effect, trước khi lưu receipt | Attempt UNKNOWN; không retry mù nếu không chứng minh idempotent |

Cơ chế barrier trong code: `infrastructure/platform/wind-platform/src/database/fault.rs`
(`FaultPoint`, biến môi trường `WIND_FAULT_POINT`). Host dừng ở barrier có tên rồi
mới bị kill; harness điều khiển là
`scripts/wa00-fault-harness.ps1` (lost-submit, host restart, stream replay, stale
file, router restart). G00 dùng chung host kill bằng `Stop-Process -Force` trong
spike; xem [spikes/README.md](../../spikes/README.md).

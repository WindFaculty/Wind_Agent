# Crash injection points

Dùng cho UC-07, SP-03, SP-04. Mỗi điểm có kill signal cứng (Process.Kill) không
cleanup để mô phỏng process crash.

| Point | Thời điểm kill | Kỳ vọng sau reopen |
|---|---|---|
| C1 | Trong transaction, trước commit (state+event) | Không có mutation nào; sequence không nhảy |
| C2 | Sau commit state+event, trước publish subscriber | State và event cùng có; subscriber đọc bù được |
| C3 | Sau `temp write + flush`, trước `rename` (artifact) | Không có file finalize; temp thuộc vùng dọn an toàn |
| C4 | Sau `rename`, trước khi commit metadata (artifact) | File tồn tại nhưng metadata trỏ tới nó; orphan scanner xử lý |
| C5 | Sau khi persist operation=dispatching, trước dispatch thật | Attempt là UNKNOWN/DISPATCHING; reconcile trước khi retry |
| C6 | Sau side effect, trước khi lưu receipt | Attempt UNKNOWN; không retry mù nếu không chứng minh idempotent |

Script chạy: `scripts/spike-crash/` (tạo ở G01/G02; G00 dùng chung host kill bằng
`Stop-Process -Force` trong spike).

# Fixtures

## repo-mini — dùng cho UC-01..UC-11

Fixture này KHÔNG chạy trực tiếp. Runtime copy vào temp workspace mỗi lần chạy
để kết quả lặp lại. Xem `docs/operations/mvp-acceptance.md`.

## G01 fixture infrastructure

Từ G01, fixture test infrastructure nằm tại đây và được nạp qua
`wind_contracts::fixtures` (feature `fixtures`). Chi tiết:
[docs/development/phase-01/g01/fixture-strategy.md](../docs/development/phase-01/g01/fixture-strategy.md).

| Thư mục | Dùng cho | Đặc điểm |
|---|---|---|
| `clock/` | unit tests | Fake clock, advance deterministic |
| `provider/scripted-model/` | G03 | Scripted model gateway (offline, không key) |
| `provider/scripted-sse/` | G03 | SSE replay scenarios (G00) |
| `tool/` | G04 | Fake tool executor (success/failure/timeout/large/cancel) |
| `worker/` | G05 | Worker response fixture (valid/invalid/hang/crash/stale) |
| `workspace/` | mọi test | Temp workspace isolated, copy `repo-mini` per test |

Quy tắc: fixture gốc read-only; mọi mutation trên bản copy temp; không cần
provider credential; không ghi mutable state dùng chung giữa các test chạy song song.

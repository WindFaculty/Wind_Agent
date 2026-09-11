# Fixtures — G01

Fixture test infrastructure cho G02–G05. Tất cả offline: không provider thật,
không credential, không DB server, không browser/Desktop.

| Thư mục | Dùng cho | Đặc điểm |
|---|---|---|
| `clock/` | unit tests | Fake clock, advance deterministic |
| `provider/` | G03 | Scripted model gateway (không gọi mạng) |
| `tool/` | G04 | Fake tool executor (success/failure/timeout/large/cancel) |
| `worker/` | G05 | Worker response fixture (valid/invalid/hang/crash/stale) |
| `workspace/` | mọi test | Temp workspace isolated, copy `repo-mini` per test |

Quy tắc:

1. Test không dùng repository developer thật; `TempWorkspace` tạo root riêng mỗi test.
2. Không đọc/ghi mutable state dùng chung giữa các test chạy song song.
3. Không yêu cầu `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `GOOGLE_API_KEY` hay bất kỳ key nào.
4. Fixture gốc là read-only; mọi mutation diễn ra trên bản copy.

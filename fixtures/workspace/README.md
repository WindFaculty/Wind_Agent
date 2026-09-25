# Fixtures — workspace

Temp workspace isolated cho test. Không provider thật, không credential, không DB
server, không browser/Desktop.

## Cách dùng

`TempWorkspace` (crate dev-only `wind-fixtures`, `tests/support/wind-fixtures/src/workspace.rs`)
tạo một root riêng cho mỗi test và copy `fixtures/repo-mini` vào đó; test chỉ mutate bản copy.

## Quy tắc

1. Test không dùng repository developer thật.
2. Không đọc/ghi mutable state dùng chung giữa các test chạy song song.
3. Không yêu cầu `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `GOOGLE_API_KEY` hay bất kỳ key nào.
4. Fixture gốc là read-only; mọi mutation diễn ra trên bản copy.

Xem [wind-fixtures README](../../tests/support/wind-fixtures/README.md) và
[fixtures/README.md](../README.md).

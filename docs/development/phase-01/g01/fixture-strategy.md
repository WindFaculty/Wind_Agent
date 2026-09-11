# G01 — Fixture Strategy

Trạng thái: implemented tại G01 (module `wind_contracts::fixtures`, feature `fixtures`). Nguồn: [g01-foundation-and-ci.md](../g01-foundation-and-ci.md) §7, [reference-environment.md](../../g00/reference-environment.md).

## 1. Mục tiêu

Cho G02–G05 một test infrastructure deterministic, isolated, offline: không provider thật, không credential, không DB server, không browser/Desktop, không Python production worker.

## 2. Thành phần

| Fixture | API | File | Dùng cho |
|---|---|---|---|
| Fake clock | `FakeClock` (`at_epoch`, `advance_seconds`, `advance_millis`, `set`) | `fixtures/clock/scenarios.json` | unit tests, G02 leases |
| Deterministic ID source | `DeterministicIds` (`session()`, `turn()`, `event()`, ...) | — | mọi test cần ID |
| Scripted provider | `ScriptedModelGateway` (`from_scenario_file`, `complete`) | `fixtures/provider/scripted-model/scenarios.json` | G03 model gateway |
| Fake tool | `FakeToolExecutor` (`full_matrix`, `invocations`) | `fixtures/tool/scenarios.json` | G04 tool executor |
| Worker fixture | `WorkerFixture` (`full_matrix`, `calls`) | `fixtures/worker/scenarios.json` | G05 IPC |
| Temp workspace | `TempWorkspace` (`empty`, `from_repo_mini`, `write/read`) | `fixtures/workspace/README.md` | mọi test cần filesystem |

## 3. Nguyên tắc bắt buộc

1. **Deterministic**: cùng script → cùng logical result; ID tuần tự; clock do test điều khiển (không sleep wall-clock).
2. **Offline**: fixture suite chạy với `OPENAI_API_KEY`/`OPENROUTER_API_KEY`/`GOOGLE_API_KEY`/`ANTHROPIC_API_KEY` absent (FIX-002, CI-008).
3. **Isolated**: mỗi test dùng `TempWorkspace` riêng; fixture gốc read-only, cache (`__pycache__`, `.pytest_cache`) không được copy.
4. **Parallel-safe**: không mutable state dùng chung giữa các test; 8 thread copy/ghi đồng thời được test (FIX-004).
5. **Không credential**: fixture không đọc/không cần key; scripted provider trả lỗi typed (`PROVIDER_TIMEOUT`, `PROVIDER_MALFORMED_STREAM`).

## 4. Bảng behavior

Scripted provider (`fixtures/provider/scripted-model/scenarios.json`):

```text
text-basic           -> text response
tool-call-then-text  -> tool-call-shaped response, rồi text
timeout              -> PROVIDER_TIMEOUT
malformed            -> PROVIDER_MALFORMED_STREAM
mixed                -> text, tool_call, timeout, malformed
```

Fake tool: `success`, `failure`, `timeout`, `large_output`, `cancel` + ghi lại mọi invocation.
Worker fixture: `valid_response`, `invalid_schema`, `hang`, `crash`, `stale_response`.

## 5. Test chứng minh

`crates/wind-contracts/tests/fixtures.rs` (FIX-001..005) + `cargo test --workspace --locked --all-features`:

| Case | Nội dung |
|---|---|
| FIX-001 | Scripted provider deterministic; replay cùng kết quả |
| FIX-002 | Chạy provider/tool fixture với 4 env key bị remove |
| FIX-003 | Hai `TempWorkspace` tách biệt; copy repo-mini sạch cache |
| FIX-004 | 8 thread ghi/đọc đồng thời trên workspace riêng |
| FIX-005 | Fake clock không tự tiến theo wall-clock; advance chính xác (kể cả subsecond) |

## 6. Mở rộng

- G02 thêm fixture SQLite file (migration/recovery) theo cùng nguyên tắc temp-isolated.
- G05 thay worker in-process fixture bằng subprocess `python/protocol_fixture/worker.py` và bổ sung test timeout/oversize thật.

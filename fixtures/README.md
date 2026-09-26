# Fixtures

Dữ liệu và kịch bản offline dùng cho acceptance/UC. Quy tắc chung: **fixture gốc
read-only**, mọi mutation diễn ra trên bản copy trong thư mục tạm; không cần
provider credential; không ghi mutable state dùng chung giữa các test chạy song
song; không chứa secret, dữ liệu cá nhân hay license bên thứ ba.

| Thư mục / file | Dùng cho | Đặc điểm |
|---|---|---|
| `repo-mini/` | UC-01..UC-11 | Repo nhỏ (CLI tính toán) có 1 lỗi off-by-one; test fail trước, pass sau |
| `tasks-20.jsonl` | campaign 20 task | `{task_id, group, repo_ref, prompt, test_before, test_after, allowed_paths, cost_cap_usd, latency_cap_s}` |
| `clock/scenarios.json` | unit test | Kịch bản fake clock, advance deterministic |
| `provider/scripted-model/scenarios.json` | G03 | Scripted model gateway (offline, không key) |
| `provider/scripted-sse/scenarios.json` | G03 | SSE replay: token/tool-call/error/giữa-stream |
| `tool/scenarios.json` | G04 | Fake tool executor (success/failure/timeout/large/cancel) |
| `worker/scenarios.json` | G05 | Worker response fixture (valid/invalid/hang/crash/stale) |
| `ipc/worker.py`, `ipc/scenarios.md` | SP-05 | Worker giả + kịch bản lỗi IPC |
| `idempotency/cases.json` | UC-10 | Cặp payload giống/khác cho cùng command key |
| `crash/points.md` | UC-07, SP-03, SP-04 | Điểm kill mô phỏng process crash |
| `p02/captured-stream.sse` | P02 router | Stream provider đã ghi lại |
| `router_live_smoke/router.json`, `router_live_smoke/dataset.json` | ADR-017 live smoke | Cấu hình service + 8 task chẩn đoán |
| `workspace/` | mọi test | Temp workspace isolated, copy `repo-mini` per test |

## Test doubles (Rust)

Fixture code dùng chung **không** nằm ở đây mà ở crate dev-only
`tests/support/wind-fixtures` (`FakeClock`, `DeterministicIds`,
`ScriptedModelGateway`, `FakeToolExecutor`, `WorkerFixture`, `TempWorkspace`).
Xem [wind-fixtures README](../tests/support/wind-fixtures/README.md).

## Nghiệm thu

Kịch bản UC-01..UC-12, ngưỡng chất lượng và cách đo: [mvp-acceptance.md](../docs/operations/mvp-acceptance.md).

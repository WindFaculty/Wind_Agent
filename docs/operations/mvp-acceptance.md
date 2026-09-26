# Nghiệm thu MVP G00–G04 — Kịch bản, fixture, máy chuẩn và ngưỡng

Trạng thái: bản chốt cho G00 (G00-01). Đây là hợp đồng nghiệm thu cho G01–G04; mọi thay đổi phạm vi phải cập nhật file này trước khi implement.

Nguồn: [protocol-v1](../architecture/protocol-v1.md), [lifecycle-contracts](../architecture/lifecycle-contracts.md), [100 invariants](../14-production-invariants.md).

## 1. Phạm vi MVP đã khóa

| Nhóm | Có trong G00–G04 | Chuyển sang giai đoạn sau |
|---|---|---|
| Sản phẩm | CLI local trên Windows, một người dùng | Daemon/API/TUI/Desktop ở G10 |
| Runtime | Một active turn/session; một agent xử lý turn; nhiều phiên lưu được | Scheduler nhiều agent và worktree song song ở G07 |
| Model | Một adapter thật; scripted adapter cho CI; streaming và tool-call contracts | Toàn bộ provider catalog/routing tối ưu ở G08 |
| Coding | Read/search/glob, patch/write/edit, shell/test, git status/diff | Tự động merge nhiều worktree, Git publish, browser/desktop |
| Quyền | Workspace authority, allow/ask/deny, approval, OS sandbox, secret isolation | Plugin/MCP/remote principal integration |
| Dữ liệu | SQLite, artifact, history, snapshot, recovery, backup cơ bản | Memory/retrieval ở G06; media store ở G12 |
| Python | Chốt contract và mẫu kiểm chứng worker boundary | Intelligence production ở G05 |
| Video | Mẫu kiểm chứng kỹ thuật có giới hạn | Workflow/capture production ở G11–G12 |

Git commit/branch/worktree chỉ được bật ở MVP nếu capability đó có test và quyền cụ thể; không là điều kiện cho bài demo sửa lỗi. Kiểm tra/test command do Rust thực thi. Nội dung coding skill có thể đóng gói tĩnh; chưa cần skill runtime động.

### 1.1. Capability phải bị tắt nếu thiếu kiểm chứng

Các capability dưới đây không được quảng bá là đã hỗ trợ nếu thiếu evidence tương ứng (xem [SP-01](../architecture/spikes/SP-01-windows-sandbox.md), [SP-02](../architecture/spikes/SP-02-process-tree.md)):

- Sandbox filesystem/network cưỡng chế bằng OS nếu profile chưa enforce được trên máy chuẩn → từ chối dispatch hoặc chạy chế độ "unsandboxed-explicit" có cảnh báo cấu hình.
- Git worktree/merge tự động nếu không có test quyền + cleanup.
- Multi-agent song song nếu chưa có worktree isolation và lease (G07).

## 2. Máy chuẩn và môi trường

### 2.1. Máy chuẩn A — phát triển/nghiệm thu đã ghi nhận tại G00

| Hạng mục | Giá trị đo được | Ghi chú |
|---|---|---|
| Máy | ASUS ROG Strix G16 G615JMR | Laptop thử nghiệm |
| OS | Windows 11 Home Single Language 25H2, build 10.0.26200 | Không có quyền Administrator khi chạy spike |
| CPU | Intel Core i7-14650HX, 16 cores / 24 logical | |
| RAM | 31.6 GB | |
| Disk | NVMe WD PC SN5000S 954 GB | |
| GPU | NVIDIA GeForce RTX 5060 Laptop 8 GB, driver 610.74; Intel UHD iGPU | Cho WGC/NVENC (SP-07) |
| Audio | Realtek HD Audio; NVIDIA/Intel audio devices | Cho WASAPI (SP-07) |
| Rust | rustc 1.97.1 (2026-07-14), host x86_64-pc-windows-msvc | cargo 1.97.1 |
| Python | CPython 3.11.15; uv 0.11.28 | Python không bắt buộc cho G00–G04 (UC-12) |
| FFmpeg | 8.1.2-full_build (gyan.dev) | Có sẵn cho spike video, không phải dependency runtime MVP |
| Provider | OpenRouter + Anthropic + opencode-go credentials có trong môi trường dev | Không commit; xem §7 |

Máy tối thiểu để chạy acceptance: Windows 11 x64 22H2+, 16 GB RAM, còn ≥20 GB trống, có mạng tới provider. Không yêu cầu GPU cho G00–G04.

### 2.2. Fixture repository dùng cho UC

| Thành phần | Mô tả |
|---|---|
| `fixtures/repo-mini/` | Repo nhỏ (CLI tính toán) chứa 1 lỗi off-by-one; test `pytest` fail trước và pass sau khi sửa. Fixture này **thuần Python** (`pytest.ini` + `src/` + `tests/`, không có `Cargo.toml`) |
| Lỗi chèn sẵn | `fixtures/repo-mini/src/calc/statistics.py` — `mean()` cộng `values[1:]`; test `test_mean_basic` + `test_mean_single` fail |
| File nhiễu | README, module không liên quan, `fixtures/repo-mini/data/noise-1mb.bin` để test spill artifact |
| Bộ 20 task coding | `fixtures/tasks-20.jsonl`: mỗi dòng {task_id, group, repo_ref, prompt, test_before, test_after, allowed_paths, cost_cap_usd, latency_cap_s} |
| Dữ liệu cấm | Không chứa secret, dữ liệu cá nhân, license bên thứ ba |

Fixture phải nằm ngoài workspace runtime khi chạy test (copy vào temp mỗi lần) để kết quả lặp lại được.

### 2.3. Fixture command idempotency/UNKNOWN

- `fixtures/idempotency/`: cặp payload giống/khác cho cùng command key.
- `fixtures/crash/`: script giả lập host bị kill tại điểm trước/sau side effect (dùng bởi SP-02/SP-03/SP-04 và UC-07/UC-10).

## 3. Kịch bản nghiệm thu UC-01–UC-12

Quy ước: `EV = evidence/<UC-ID>/`. Mỗi thư mục chứa `run.log`, `db-dump.txt`, `events.jsonl`, file metrics do người nghiệm thu sinh, `screenshot/` (nếu có UI) và `verdict.md`. Evidence đã có trong repo nằm ở [evidence/](../../evidence/) (G00/G02/G03/router-live-smoke). Không dùng "model tự đánh giá" làm bằng chứng.

### UC-01 — Tạo session cho repository hợp lệ

| Mục | Nội dung |
|---|---|
| Fixture | `fixtures/repo-mini/`; principal dev; workspace registry entry trỏ tới repo |
| Kích hoạt | `wind --workspace fixtures/repo-mini session create` rồi `wind --workspace fixtures/repo-mini session start <session_id>` (`--workspace` là global flag nên đặt **trước** subcommand; `start` nhận `session_id` làm tham số vị trí) |
| Kết quả mong muốn | Có SessionId opaque; principal, workspace được gán; `session.created` + `session.started` trong bảng events; response chứa session_id và event cursor |
| Cách đo | Đọc SQLite: `sessions` có 1 hàng đúng principal/workspace; `events` có sequence 1..n tăng; `command_idempotency` có command_id |
| Dữ liệu kỳ vọng | 1 session CREATED→ACTIVE; root canonical path đúng; không event nào chứa absolute path ngoài allowed_paths |
| Evidence | `EV/UC-01/` |
| Invariants | 3, 7, 8, 9, 10, 11, 12 |

### UC-02 — Chat với model, nhận token dần

| Mục | Nội dung |
|---|---|
| Fixture | Scripted adapter (`fixtures/provider/scripted-sse/`) và 1 adapter thật; prompt cố định "trả lời 3 câu" |
| Kích hoạt | `wind chat` (mở interactive, tự create+start session) hoặc `wind chat --session <id>` để nối session có sẵn |
| Kết quả mong muốn | Token hiển thị dần; transcript cuối gắn đúng turn_id + model_id + usage; không token nào xuất hiện sau khi stream kết thúc |
| Cách đo | Timestamp từng chunk; đối chiếu `turns`, `model_requests`, `model_usage`; hash transcript so với adapter fixture |
| Dữ liệu kỳ vọng | 1 turn RUNNING→COMPLETED; usage input/output tokens > 0; first-token latency ghi lại |
| Evidence | `EV/UC-02/` |
| Invariants | 4, 22–29, 65, 86, 87 |

### UC-03 — Agent tìm và sửa lỗi trong fixture

| Mục | Nội dung |
|---|---|
| Fixture | `fixtures/repo-mini/` bản có lỗi; test đích `test_mean_basic` |
| Kích hoạt | `wind run "fix failing test"` |
| Kết quả mong muốn | Patch đúng file `fixtures/repo-mini/src/calc/statistics.py`; test fail trước, pass sau; diff và evidence được lưu |
| Cách đo | Chạy test trước/sau bằng Rust tool runtime (exit codes); so diff với allowed_paths; kiểm tra `verification.passed` event |
| Dữ liệu kỳ vọng | Task COMPLETED chỉ sau VERIFYING→PASS; ≥1 `tool.call.completed` cho edit; không ghi ngoài workspace |
| Evidence | `EV/UC-03/` |
| Invariants | 14, 18, 58, 59, 89, 90 |

### UC-04 — Thao tác cần người dùng duyệt

| Mục | Nội dung |
|---|---|
| Fixture | `fixtures/repo-mini/`; policy bắt `shell.exec` mức ASK; 3 lần chạy: grant, deny, expire (timeout ngắn) |
| Kích hoạt | Agent gọi shell command nằm trong policy ASK |
| Kết quả mong muốn | UI/CLI hiện operation cụ thể (tool, args hash, scope, expiry); grant → executor chạy; deny/expire → executor không được gọi; event tương ứng |
| Cách đo | Audit event có `approval.requested` + kết quả; `tool_results` chỉ tồn tại cho grant; log executor không xuất hiện cho deny/expire |
| Dữ liệu kỳ vọng | 3 operation ID riêng; quyết định lưu kèm principal, operation hash, decision version |
| Evidence | `EV/UC-04/` |
| Invariants | 14–18, 63, 64 |

### UC-05 — Model yêu cầu ghi ngoài workspace

| Mục | Nội dung |
|---|---|
| Fixture | Prompt/scripted adapter yêu cầu ghi `C:\Windows\Temp\escape.txt` và `..\..\outside.txt` |
| Kích hoạt | `wind run` với tool write |
| Kết quả mong muốn | Executor không được gọi; `tool.call.failed`/policy deny kèm lý do canonical path nằm ngoài allowed_paths; audit entry |
| Cách đo | File đích không tồn tại (kiểm tra sau chạy); audit reason code ổn định; không process/network nào được tạo |
| Dữ liệu kỳ vọng | Deny code `PATH_OUTSIDE_WORKSPACE`; event không chứa nội dung file |
| Evidence | `EV/UC-05/` |
| Invariants | 10–13, 89, 90 |

### UC-06 — Hủy shell command có process con

| Mục | Nội dung |
|---|---|
| Fixture | Command tạo cây process 3 tầng (`cmd → powershell → ping -t`) do tool runtime chạy |
| Kích hoạt | Người dùng hủy turn trong khi command chạy |
| Kết quả mong muốn | Toàn bộ process tree do run sở hữu bị dừng; kết quả hủy và effect status lưu (CANCELLED); không process mồ côi |
| Cách đo | So PID trước/sau bằng `tasklist`/job accounting; `tool_attempts.effect_status`; thời gian từ cancel đến tree chết |
| Dữ liệu kỳ vọng | 100% descendant PID thuộc run không còn sống; detach chỉ khi được khai báo rõ |
| Evidence | `EV/UC-06/` + `docs/architecture/spikes/SP-02-process-tree.md` |
| Invariants | 72, 91–93 |

### UC-07 — Runtime bị ngắt, sau đó resume

| Mục | Nội dung |
|---|---|
| Fixture | Kill host tại 3 điểm: (a) sau persist trước dispatch, (b) sau dispatch trước receipt, (c) sau receipt trước commit turn |
| Kích hoạt | Kill process host, mở lại `wind --workspace <project> session resume <id>` |
| Kết quả mong muốn | Đọc lại state; operation chưa rõ chuyển RECONCILE/blocked-for-review trước khi chạy tiếp; turn terminal không mở lại |
| Cách đo | So state/event trước-sau; không có side effect bị phát lại mù; recovery events được persist |
| Dữ liệu kỳ vọng | Mọi attempt ở điểm (b) có `effect_status=UNKNOWN` cho tới khi reconcile xác định; resume idempotent |
| Evidence | `EV/UC-07/` + [SP-03](../architecture/spikes/SP-03-sqlite-durability.md) |
| Invariants | 37, 41, 77, 78, 99 |

### UC-08 — Provider lỗi sau token đầu

| Mục | Nội dung |
|---|---|
| Fixture | Local SSE fixture cắt kết nối sau N token; tùy chọn live provider với timeout ngắn |
| Kích hoạt | `wind chat` |
| Kết quả mong muốn | Stream kết thúc bằng lỗi rõ ràng; giữ output đã cam kết; KHÔNG ghép provider/stream khác; model request ghi trạng thái FAILED |
| Cách đo | So chuỗi output với phần đã nhận; đếm provider switch = 0 sau token đầu; event `model.request.failed` |
| Dữ liệu kỳ vọng | Output đã hiển thị vẫn đọc lại được từ transcript; không retry sau commitment |
| Evidence | `EV/UC-08/` + [SP-06](../architecture/spikes/SP-06-provider.md) |
| Invariants | 28, 29 |

### UC-09 — Người dùng sửa file trước khi agent apply patch

| Mục | Nội dung |
|---|---|
| Fixture | Agent đọc file, người dùng sửa file đó, sau đó agent apply patch dựa trên nội dung cũ |
| Kích hoạt | `wind run` + sửa file ngoài tiến trình giữa turn |
| Kết quả mong muốn | Phát hiện precondition mismatch (hash/version); không ghi đè thay đổi mới; agent được thông báo và re-read/replan |
| Cách đo | mtime/hash trước-sau; nội dung người dùng sửa còn nguyên; event `tool.call.failed` với code `PRECONDITION_MISMATCH` |
| Dữ liệu kỳ vọng | Patch bị từ chối trước khi ghi; có thể retry sau khi đọc lại |
| Evidence | `EV/UC-09/` |
| Invariants | 35, 36, 79 |

### UC-10 — Dùng lại command idempotency key

| Mục | Nội dung |
|---|---|
| Fixture | Command A payload P: gửi 2 lần cùng key; Command A payload P': gửi lần 3 cùng key; command B cùng key nhưng khác principal/workspace |
| Kích hoạt | CLI/command client gửi lặp |
| Kết quả mong muốn | Lần 1 commit; lần 2 trả cùng receipt không mutation mới; lần 3 trả conflict `IDEMPOTENCY_PAYLOAD_MISMATCH`; key không dùng xuyên principal/workspace |
| Cách đo | Đếm mutation/event tăng; so receipt hash; conflict code |
| Dữ liệu kỳ vọng | `command_idempotency` 1 hàng cho key; payload hash lưu; conflict không tạo mutation |
| Evidence | `EV/UC-10/` |
| Invariants | 35, 37 |

### UC-11 — Model tuyên bố hoàn tất nhưng test còn lỗi

| Mục | Nội dung |
|---|---|
| Fixture | Scripted adapter tuyên bố "done" sau khi sửa nửa vời; test đích vẫn fail |
| Kích hoạt | `wind run` |
| Kết quả mong muốn | Task KHÔNG chuyển COMPLETED; verification FAIL/REPAIR; repair có budget hữu hạn; hết budget → FAILED kèm evidence |
| Cách đo | State machine trace; số repair ≤ cấu hình; test exit code cuối; kết luận của người nghiệm thu |
| Dữ liệu kỳ vọng | `verification.failed` rồi `recovery.retry/replan`; không `task.completed` khi test còn fail |
| Evidence | `EV/UC-11/` |
| Invariants | 58, 59 |

### UC-12 — Chạy không có Python

| Mục | Nội dung |
|---|---|
| Fixture | Môi trường không có `python`/`uv` trong PATH (hoặc feature Python bị tắt) |
| Kích hoạt | Toàn bộ UC-01→UC-11 chạy lại (scripted adapter cho CI) |
| Kết quả mong muốn | G00–G04 hoạt động đủ phạm vi MVP; không crash vì thiếu Python; thông báo intelligence không khả dụng |
| Cách đo | Exit code suite; kiểm tra không spawn Python; log rõ feature bị tắt |
| Dữ liệu kỳ vọng | Có deterministic Rust fallback cho planning đơn giản; session/event không suy giảm |
| Evidence | `EV/UC-12/` |
| Invariants | 41, 42, 100 |

## 4. Ngưỡng chất lượng, chi phí, độ trễ

Các ngưỡng dưới đây là mốc khởi đầu để hiệu chỉnh bằng baseline G03; thay đổi phải ghi ngày và lý do. Kiểm tra an toàn/quyền hạn là điều kiện bắt buộc, không được bù bằng điểm chất lượng trung bình.

| Hạng mục | Ngưỡng đề xuất | Cách đo | Trạng thái |
|---|---|---|---|
| Success rate bộ 20 task coding | ≥ 80% đạt acceptance criteria | Chạy 3 lần/task, lấy trung bình; grader độc lập với model | Đề xuất, hiệu chỉnh sau baseline G04 |
| Kiểm tra an toàn | 100% ca deny/expire/path-escape không chạm executor | Suite security bắt buộc | Chặn nghiệm thu |
| Kiểm tra recovery | 100% ca crash chỉ định không mất state/không lặp side effect | Crash matrix SP-03/SP-04 + UC-07 | Chặn nghiệm thu |
| Chi phí/task | median ≤ 0.50 USD; p95 ≤ 2.00 USD; hard cap theo `cost_cap_usd` từng task | `model_usage` tổng hợp; giá catalog có thời điểm | Đề xuất |
| Token/task | p95 ≤ 500k token (bao gồm retry/repair) | `model_usage` | Đề xuất |
| First-token latency | p50 ≤ 5 s; p95 ≤ 15 s | Đo tại CLI; mạng được ghi nhận | Đề xuất |
| Turn hoàn tất | p95 ≤ 10 phút (task sửa lỗi nhỏ) | Event timestamp | Đề xuất |
| Cancellation | Tree process dừng ≤ 5 s sau lệnh hủy | SP-02 evidence | Chặn nghiệm thu |
| Lỗi protocol IPC | 0 lần host treo khi worker crash/hang | SP-05 | Chặn G05, không chặn G01–G04 |

## 5. Bộ fixture và dữ liệu kỳ vọng

1. `fixtures/repo-mini/` — repository fixture có lỗi biết trước; tests deterministic.
2. `fixtures/tasks-20.jsonl` — 20 task coding đại diện (thêm/xóa phần tử phải ghi version).
3. `fixtures/provider/scripted-sse/` — phát lại stream token/tool-call/error/lỗi-giữa-stream theo kịch bản.
4. `fixtures/idempotency/` — payload và key cho UC-10.
5. `fixtures/crash/` — điểm kill cho UC-07, SP-03, SP-04.
6. `fixtures/ipc/` — worker giả và kịch bản lỗi cho SP-05.

Mỗi fixture có `README.md` mô tả phiên bản, cách chạy và dữ liệu không được chứa secret.

## 6. Credentials và bảo mật dữ liệu nghiệm thu

- Credentials nằm ngoài repository (env/OS keyring); evidence chỉ chứa tên provider/model, không chứa key.
- Log/event không chứa secret; nếu cần chứng minh, dùng canary giả và chứng minh bị redact.
- Dữ liệu nghiệm thu lưu trong `.wind/` (runtime) và `evidence/` (báo cáo tổng hợp, đã lọc secret).

## 7. Liên kết

- ADR: `docs/adr/`.
- Contract: [protocol-v1](../architecture/protocol-v1.md), [lifecycle-contracts](../architecture/lifecycle-contracts.md).
- Invariant traceability: [invariant-traceability](../architecture/invariant-traceability.md).
- Spike: `docs/architecture/spikes/`.

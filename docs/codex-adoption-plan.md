# Kế hoạch hấp thụ mã nguồn OpenAI Codex CLI

> **Trạng thái: bản 2, sửa sau vòng phản biện.** Bản 1 đã bị rút lại ở ba
> điểm cấu trúc (mục 0). Giữ nguyên mọi phần không bị phản biện.
>
> **Upstream đã pin:** `github.com/openai/codex` @ `c248f6d48b97eb4a2aa56147a0b11b7d763278b9`
> (2026-09-29), clone `--depth 1`. **Giấy phép: Apache-2.0** (`LICENSE`, kèm
> `NOTICE`). Đây là bản *hiện hành* — 119 crate trong `codex-rs/`, `core/src`
> một mình ~8,9 MB Rust — không phải bản cũ nhiều người mô tả.
>
> **Repo này đã pin (P0.1):** `WindAgent` @ `d592aa05143fd0102f7aa592ee9c53fd3ef79b61`
> (2026-09-29), nhánh `integration/p00-baseline`. Đây là SHA **nền** mà các
> tuyên bố dưới được đối chiếu; các thay đổi P0/P1 nằm ngoài SHA này.
>
> Quy ước trích dẫn: `codex-rs/<path>:<line>` cho Codex, `path:line` cho
> WindAgent. Nơi tài liệu nội bộ lệch code, nêu tường minh.

---

## T. Nhật ký thực thi — 2026-09-29

Mục này ghi lại **kết quả thật** của vòng chạy đầu tiên. Mọi dòng đều truy
được tới `file:line` đã mở đọc; phần nào chưa làm thì ghi "chưa", không
ghi dự kiến.

### T.1 Đã xong

| # | Kết quả | Bằng chứng |
|---|---|---|
| P0.1 | Pin SHA hai repo | Đầu tài liệu, dòng 6–13 |
| P0.2 | `first_token_at` **đã có sẵn trong codebase**, không cần viết | `agent/wind-agent/src/execution/model_step.rs:259-310` (`RunConsumer::note_first_visible_token`), ghi qua `record_first_token` tại `infrastructure/adapters/wind-adapters/src/persistence/model/request.rs:186-212` (dùng `COALESCE` nên chỉ chốt lần đầu) |
| P0.3 | `.gitignore` — **hai** tầng lỗi, không phải một | xem T.3 |
| P1.1 | Bỏ `create` khỏi hợp đồng `write_file` | `infrastructure/adapters/wind-adapters/src/tools/concrete/mutate.rs`, 8 unit test |
| P1.2 | Cửa sổ lịch sử trượt + nhận diện ranh giới | `persistence/agent/turn.rs:328-355`, `history/unit.rs` (`units_from_windowed_history`), 11 + 4 test |
| P1.3 | `bound_output` giữ head + tail | `runtime/execution/wind-tooling/src/execution/normalize_result.rs`, 8 unit test |
| P1.4 | Gỡ integration tool khỏi schema — theo **hướng A**, xem T.5/T.6 | `wind-adapters/src/tools/pipeline/mod.rs`, `wind-runtime/src/composition/{tooling,runtime_builder,integrations}.rs` |
| P2.1a | `turn.cancel` bền vững ghi **request** thay vì ghi trạng thái terminal — xem T.7 | migration `0014`, `wind-agent/src/cancellation/durable.rs`, `execute_turn.rs:127-143` |
| P0.4b | Đo **unwind** của turn (4 nhánh, n=20) — xem T.8 | `runtime/wind-runtime/tests/p04_cancel_unwind.rs` |
| P0.4c | Đo **cây tiến trình** chết sau cancel (n=20) — xem T.8 | `infrastructure/platform/wind-platform/tests/cancel_kill_latency.rs` |
| P2.1c | Huỷ đánh thức được provider, không còn chờ hết lát 50 ms — **đo lại rồi**, `cross_thread` 67.25 → 10.87 ms p50 — xem T.9 / T.9b | `services/router/wind-model/src/application/attempt.rs:36`, `:165-188` |
| P2.1b | **Kết quả âm** về grace trên đường turn (T.9), nhưng **phần dừng stream đang bay đã làm** — watcher 50 ms bắn `CancelToken`; poll là *lựa chọn* được lập luận, không phải sàn suy ra. Hằng `POLLER_JOIN_GRACE = 500 ms` có lý do cụ thể: poller có thể kẹt trong `busy_timeout` của SQLite. 3/3 xanh, mutation-check đỏ khi tắt watcher — xem T.7 | `agent/wind-agent/src/cancellation/in_flight.rs:82,94`; `agent/wind-agent/tests/in_flight_cancel.rs` |
| P2.3 | Commit bị từ chối thì **không được báo thành công** — xem T.10 | `wind-agent/src/execution/response_commit.rs:202-249` |
| P2.4 | `TurnAborted` / `CodingAborted`: turn đã đi thì báo abort, không báo failed — xem T.11 | `wind-agent/src/execution/execute_turn.rs:69-75`; `execution_loop.rs:106-111`; `chat.rs:485-503` |
| P3.1 | Cổng: hash cũ bị từ chối **và** sự từ chối đó bền vững — xem T.12 | `infrastructure/adapters/wind-adapters/tests/tool_pipeline.rs` (`a_file_changed_between_read_and_write_is_caught_and_not_overwritten`, `a_fresh_hash_still_writes_and_replaces_the_file`) |
| P3.2 | **Đóng — CLOSE-AS-SUPERSEDED.** Chi phí *khi đã gọi* đo rồi: gộp call thắng không cần thread (3.186 ms so với 7.675 ms). Tần suất *thật* cũng đo rồi: **chỉ 4,4% tool call** nằm trong nhóm mà `read_files` gộp thật được (141/3.218) — con số 68,6% nếu tính mọi read-only là **thổi phồng**, vì `grep_text`/`search_files`/`git_status`/`repository_tree` không mang đường dẫn. Nhánh song song hoá không còn gì đủ lớn để sửa. Cổng 28/28 xanh — xem T.15 | `benchmark_runs/harness/measure_read_grouping.py`; `tools/concrete/read.rs:37-39`; `tool_pipeline.rs` (`the_cost_of_a_read_only_call_is_measured_against_the_cost_of_overlapping_it`, `the_ledger_is_marked_dispatching_before_the_tool_body_runs`, `a_pending_approval_is_resumable_by_a_pipeline_that_did_not_create_it`) |
| P3.3 | **Xong — nối `active_files` vào pack, có bằng chứng biến dị.** Pack giờ đọc `changed_files` **∪** phần `active_files` có `mutating`. Vòng trước lấy `active_files` trần, nên một lần *đọc lại file vừa sửa* xoá mất mục trong `changed_files` mà lặp lại cùng đường đó sẽ giữ. Test mới **đỏ khi dùng cách chia naively** — bộ cũ không thể bắt được lỗi này. 18/18 xanh — xem T.13. **Vế cuối (bất biến resume) cũng xong:** 2/2 xanh, có chống thoái — xem dưới | `agent/context/wind-context/src/pack/build.rs`; `agent/context/wind-context/tests/context_pack.rs` (`reading_a_file_back_does_not_erase_the_edit_that_producing_it`); `tests/resume_pack_invariant.rs` |
| P2.2 | **Rà xong → kết luận là KHÔNG DỰNG** — 14/14 failpoint đã có test crash. Ba mảnh ghép dedup đã có mà không ai nối; khe thật thu hẹp còn **legibility** (duyệt hai lần cho *một* hành động, không có gì báo trùng), không phải double-effect. Test đo vế 3 **xanh**. Tiền đề thiết kế của vế 3 **đã đo**: **0** `tool_call_id` lặp trên 3298/3236/2699 dòng — nhưng turn thường không tái vào, nên con số đó **không** trả lời được câu hỏi; phép đo còn treo và **không còn bị key chặn** (T.17). Cần một quyết định thiết kế, không cần thêm việc — xem T.14 | `infrastructure/platform/wind-platform/src/database/fault.rs:9-40`; `tool_pipeline.rs` (`re_dispatching_the_same_tool_call_id_runs_the_effect_again`); `benchmark_runs/tool_call_id_repeats.json` |

**Số đo cuối, một lần chạy tuần tự duy nhất, không tranh chấp:**

```text
cargo test -p wind-adapters --locked --all-features -- --test-threads=1
→ 35 test binary · 309 passed · 0 failed · 2 ignored · exit 0
```

Hai `ignored` đã truy nguồn: `windows_sandbox.rs:225` (helper chỉ được test
khác gọi, có sẵn từ trước) và `tool_pipeline.rs:389` (test P1.4 do tôi thêm,
xem T.5). Không có `ignored` nào khác trong crate.

Suite nặng nhất trong lần chạy đó: hai binary 5 test, lần lượt 254,35 s và
112,18 s (khớp `p21_acceptance` / `p21_closed_loop` chạy đơn lẻ ở trên), một
binary 7 test 114,09 s và một binary 1 test 87,92 s.

> **Giới hạn của con số trên:** lệnh đã lọc output bằng
> `Select-String -Pattern "^test result:|^error|FAILED"`, nên phần lớn dòng
> `Running tests\...` bị mất và **tên binary không còn trong log**. Tôi chỉ khẳng
> định được tổng số, số `ignored`, và exit code. Hai binary 5 test nặng được
> *ghép cặp* với `p21_*` theo số test + thời gian, không phải theo tên — nếu cần
> bản ghi gắn tên, phải chạy lại không lọc.

Các suite khác đã xanh khi chạy **đơn lẻ**: `mutate` 8/8, `normalize_result` 8/8,
`history` 11/11, `session_message_window` 4/4, `cancel_channel_latency` 3/3
(crate `wind-platform`, **không** nằm trong lần chạy trên),
`wind-context` + `wind-tooling` (99/4/13/8/7/21/5, 0 đỏ). Lệnh đều kèm
`--test-threads=1` theo `AGENTS.md`.

> **Cạm bẫp vận hành, đã dính một lần:** hai suite `p21_*` dựng index toàn cây
> và **nhạy với tranh chấp tài nguyên**. Chạy ba job `cargo test` nặng song song
> trên cùng workspace cho kết quả tự mâu thuẫn trên **cùng một cây**:
> `p21_acceptance` đỏ 4 test ở run kèm crate khác, rồi lại xanh 5/5 ở run
> chỉ-wind-adapters — và ngược lại `p21_closed_loop` mới là thứ đỏ. Chạy lại
> **tuần tự, từng binary một** thì xanh. Đây là flake do lịch chạy, không phải
> hồi quy; nhưng nó có thể làm một báo cáo "xanh" thành sai.
>
> Vì vậy một tuyên bố "toàn bộ `wind-adapters` xanh" đã bị tôi rút lại ở giữa
> phiên làm việc: nó dựa trên một run song song. Con số 309/0/2 ở trên là con
> số duy nhất đáng dùng, và nó đến từ run tuần tự.

### T.2 Bảy chỗ kế hoạch lệch với code — đã kiểm chứng

1. **§3.1 trích `agent/wind-agent/src/control/handler.rs:463`. File này không
   tồn tại.** Thật là `runtime/wind-runtime/src/control/handler.rs`.
2. **§5 và §3.3 trích `history/unit.rs:175` cho `observations()`.** Hàm thật
   ở `agent/context/wind-context/src/working_set/mod.rs:194-196`.
3. **Cổng P0.3 viết ngược chiều.** `git check-ignore` trả **0** nghĩa là *bị
   ignore*; muốn track được thì phải là **1**. Cổng đúng là:
   `wind_agent.py` → exit 1; `compare_20260928` → exit 0.
4. **§4 bảo "giữ nguyên SQL" nhưng cổng của chính nó không thể đạt nếu
   giữ nguyên SQL.** `units_from_history` nhận `&[HistoryMessage]` đã bị
   `LIMIT` cắt sẵn, không thể hồi phục một row chưa từng được fetch. Đã đảo
   thứ tự SQL; phần sửa tầng dưới này bắt buộc.
5. **`context_strategy = "reject"` là mặc định ship**
   (`config/providers.toml:26`), nên `drop_oldest_units` **không bao giờ**
   chạy trong production. Chỉ dẫn P1.2 "dùng `drop_oldest_units`" mô tả
   đúng nhưng không phải đường đi của production.
6. **§3.4 đánh số là P1.4, roadmap §7 đánh số là P1.3.** Đã theo roadmap
   (P1.3 = head/tail); P1.4 là việc gỡ `delegate`.
7. **Bảng ở §0.1 và roadmap §7 hàm ý P2.2 phải dựng mới.** Cơ chế resume có
   điều kiện (WA01.P1.T3/T4) **đã có và đã nối vào `chat`**. Tệ hơn nữa, fault
   injection *theo từng điểm commit* cũng **đã đủ 14/14** — nó không phải cái
   thiếu. Cái thiếu thật là dấu vết effect ở cấp request và dedup mức tool call.
   **Cả hai đã được chốt (2026-09-30), không còn là quyết định treo**: P2.2 **dựng**
   — và dựng ở đường `coding`, không phải `chat`, vì nhánh `coding_step = true` sống
   trong production còn nhánh `chat` thì không; dedup thì **không dựng chốt chặn** vì
   sự kiện cần chặn **không xảy ra trong corpus**. Xem T.14, §17.8 và T.17.

### T.3 P0.3 — bug có hai tầng

Tầng một là `/benchmark_runs/` (có dấu slash) đè lên chuỗi re-include. Bản
nháp trích nó ở `.gitignore:70`; **dòng 70 nay trống** — luật đã dời lên
`:48-55`, và dòng `:87` giữ lại dòng chú thích ghi nó từng ở đó. Trích theo vị
trí cũ là trích vào một dòng rỗng, tức trích vào cái không có.

Nhưng sửa riêng luật `/benchmark_runs/` **không đủ**: `/benchmark_runs/harness/*`
cũng loại chính thư mục `wind_harbor`, nên `!` bên trong thành chết. Đã thêm
`!/benchmark_runs/harness/wind_harbor/`.

Bằng chứng phải là **exit code**, không phải đếm file: bản nháp ghi "`git add -An`
đưa lên được 20 file", và con số đó chết ngay lần probe kế tiếp ra đời — nay là
24, không phải vì còn hơn mà vì `measure_gates.py`/`rate_check.py` đã được track
nên `git add -An` không liệt kê chúng. Phép kiểm ổn định là cặp `check-ignore` ở
T.2 mục 3, và nó đúng trên cả hai vế kể từ 2026-09-30.

### T.4 P0.4 — chuỗi cancel: **một đường đúng, một đường đứt, một đường nguy hiểm**

Bản nháp đầu tiên của mục này vẽ một sơ đồ 5 bước duy nhất và kết luận "chuỗi
đứt". Đọc lại từng nhánh cho thấy có **ba** đường cancel riêng biệt, và chỉ
một đường hỏng. Sơ đồ cũ sai ở bước 1 và 5.

| # | Đường | Có chạm `CancelToken` không? | Dấu bền vững ghi gì | Kết luận |
|---|---|---|---|---|
| 1 | Control execution, cùng process — `control.execution.cancel` | **Có** | `request_cancel` → `Requested` | **Đúng** |
| 2 | Chat turn, cùng process — `wind cancel` trong terminal đang chạy | **Có** | runner tự persist | **Đúng** |
| 3 | Chat turn, process khác — `wind cancel` từ terminal thứ hai | **Không** | ghi thẳng `CANCELLED` | **Hỏng** |

**Đường 1 — đúng, và là mẫu để noi theo.** `control/handler.rs:450-473` gọi
`cancel_coding_execution` (`facade/executions.rs:52-94`) ghi một *request* rồi
`self.cancels.signal(operation_id)` nếu `signal_required` — `ExecutionCancels`
(`control/execution.rs:117-155`) là `Mutex<BTreeMap<String, CancelToken>>` và
`signal` gọi `token.cancel()`. ACK ghi rõ `worker_signalled`; nó không mạo
nhận hiệu ứng đã dừng.

**Đường 2 — đúng.** `facade/agents.rs:161` thử `signal_cancel(turn_id)` trước
(`agent/wind-agent/src/cancellation/registry.rs:29-37`, process-local); thành
công thì trả `CancelTurnOutcome::Requested` và không ghi gì vào DB.

**Đường 3 — hỏng, và tệ hơn "không làm gì".** Khi `signal_cancel` trả false
(tức CLI chạy ở process khác, `chat.rs:657`), nó ghi **command bền vững**
`turn.cancel`. Handler của command đó là `cancel_turn_in_tx`
(`agent/wind-agent/src/cancellation/durable.rs:36-64`), và nó **không ghi một
cờ "yêu cầu huỷ"** — nó gọi thẳng `tx.finish_turn(turn_id, TurnState::Cancelled, now)`
rồi `tx.cancel_request(...)` cho từng model request còn sống.

Nghĩa là: worker đang chạy **không được báo gì**, không bị `token.cancel()`,
không có gì poll trạng thái turn — còn DB thì bị ghi đè `CANCELLED` dưới chân
nó. Turn còn sống về mặt vật lý, chết về mặt durable. Đây là hành vi ngược
với đường 1 ở cùng một codebase.

Về mặt cơ chế, cả hai registry đều process-local, và toàn bộ vòng lặp chỉ hỏi
token trong bộ nhớ: `execution_loop/step.rs:110`, `tool_step.rs:128`,
`deadline_probe.rs:65,154,243` đều là `is_cancelled()` trên `CancelToken`. Không
chỗ nào đọc lại DB. Heartbeat của worker
(`control/execution.rs:214-247`, 10 s/lần) cũng chỉ gia hạn lease, không đọc
cờ huỷ.

**Hệ quả cho phạm vi P2.1a — phải sửa thêm một việc nữa mà sơ đồ cũ bỏ sót:**
P2.1a không chỉ "dựng kênh". `turn.cancel` bền vững phải đổi từ **ghi trạng
thái terminal** sang **ghi request** (giốn `ControlCancelOutcome::Requested` ở
`facade/executions.rs:74-79`), và kênh mới phải mang yêu cầu đó tới
`CancelToken`. Nếu chỉ nối kênh mà giữ nguyên handler, ta sẽ có một kênh
cancel *đã nối* mà lệnh huỷ vẫn cưỡng ép ghi `CANCELLED` — tức là vẫn hỏng,
chỉ hỏng theo kiểu khác.

**Đo latency (`infrastructure/platform/wind-platform/tests/cancel_channel_latency.rs`,
Windows 11, build debug, 6 lần chạy):**

| Đường | p50 | p95 | p99 | max |
|---|---|---|---|---|
| Round-trip trên kết nối đã mở (n=500) | 7,7–16,4 µs | 17,3–26,3 µs | 32–86 µs | 101–244 µs |
| Kết nối lạnh + round-trip (n=40) | 10,4–10,5 ms | 10,7–10,8 ms | 10,8–10,9 ms | 10,8–10,9 ms |

Kết quả quan trọng nhất: **kết nối lạnh đều đặn ~10,5 ms ở mọi phân vị** — đây
không phải tranh chấp. Nó là `NamedPipeClient::connect` lùi 10 ms cố định khi
gặp `ERROR_FILE_NOT_FOUND` rồi thử lại (`infrastructure/platform/wind-platform/src/ipc/pipe.rs:474-479`).
Bản đo đồng bộ (server đã đứng trong `accept`) mới lộ ra điều này; bản đo
không đồng bộ ra phân vố nhị phân, p50 41 µs, dễ đọc nhầm thành "rẻ".

**Số nào đáng tin — và đây là đính chính so với bản nháp trước.** Bản nháp ghi
"3 lần chạy ổn định" cho cả hai hàng. Ba lần chạy lại 2026-09-30 cho thấy
chỉ một hàng giữ được: **kết nối lạnh**, vì nó là một `sleep(10ms)` cộng phần
trăm µs nên phẳng (10,37 / 10,50 / 10,54 ms). Hàng **kết nối đã mở** là đo việc
thật và p50 của nó **nhảy 7,7 → 16,4 µs**, hơn gấp đôi, giữa các lần chạy trên
cùng máy. Đừng trích nó ra làm hằng. Cái đọc được từ hàng đó là *thứ tự* —
~10 µp so với ~10 ms — chứ không phải giá trị tuyệt đối.

Hệ quả cho P2.1: **transport không phải kẻ quyết định hằng grace.** Kênh dài
hạn tốn ~10 µp (thứ tự, không phải hằng — xem đính chính trên); kênh
mở-mới-tắt tốn ~10,5 ms trước khi gửi được byte đầu. Hằng
grace phải đến từ **thời gian unwind** (từ `token.cancel()` đến lúc model stream
dừng thật), không phải từ pipe.

**Nghịch lý thứ tự phụ thuộc, kế hoạch chưa nói trước:** cổng P0.4 là "chốt
hằng grace **sau khi đo**", nhưng *thứ cần đo* là interrupt end-to-end, và điều
đó **chưa đo được** khi đường huỷ cross-process còn đứt (đường 3 trong bảng
trên). Grep toàn `core/` không tìm thấy hằng
grace cancel nào (`GRACE`/`grace`/`Duration::from_millis(100)` — 0 kết quả), nên
đây không phải "chờ đặt hằng số" mà là **hằng số chưa tồn tại**: worker chỉ chờ
token, mà token thì không tới. Thứ tự đúng: dựng kênh (P2.1a) → đo unwind
(P0.4b) → chốt hằng (P2.1b). Nếu giữ thứ tự trong §7 thì P2.1 sẽ phải chọn một
con số mà không có cơ sở nào để chọn.

### T.5 P1.4 — tiền đề sai ở **cả hai** vế

Cổng của P1.4 ("không còn tool advertised mà không dispatch được") **đang đỏ**,
nhưng không phải vì lý do kế hoạch nêu.

**Vế `delegate` — kế hoạch sai.** `delegate` không nằm trong một "roster" cần
gỡ. Nó được depth-gate sẵn: `concrete/mod.rs:78` gọi `delegate::roster(depth)`,
`roster` trả rỗng ở hoặc trên cap (`delegate.rs:132-142`), và `execute` chạy
thật. Nó nằm trong registry, dispatch được. Điều đúng là nó là một **no-op
được dán nhãn trung thực** — `persisted: false` và description ghi thẳng
"Nothing runs" (`delegate.rs:3-8`, `:331-339`). Đó không phải hợp đồng hỏng.

**Vế integration tool — bug thật, và kế hoạch nói dưới mức.** Đường đầy đủ:

1. `runtime_builder.rs:328-335` — `IntegrationRuntime::open_with(...)` rồi
   `integrations.tool_definitions()`.
2. `integrations.rs:349-358` — trả descriptor của **mọi** entry trong catalog.
3. `tooling.rs:364-365` — `pipeline.with_integration_tools(...)`.
4. `pipeline/mod.rs:250-262` — `tool_schemas()` **publish** cho model.
5. `pipeline/mod.rs:303-313` — `dispatch` chỉ resolve qua `self.registry.validate`.

`with_integration_tools` chỉ push vào một `Vec`, **không** đăng ký gì vào
registry. Nên tên integration tool tới `dispatch` là `UnknownTool`. Đường thật
để chạy là `IntegrationRuntime::dispatch` (`integrations.rs:392`), chỉ reachable
qua `integration_dispatch` (`control/integration.rs:44`) — control protocol, không
phải tool loop của agent. **Không có cầu nối nào.**

Đã viết test chứng minh (`tool_pipeline.rs`, `every_advertised_tool_is_registered_for_dispatch`):
đỏ đúng như dự đoán, thông điệp chỉ đúng tên `blender.inspect`. Để ở trạng thái
`#[ignore]` vì cả hai hướng sửa đều phá thứ gì đó có chủ ý — xem T.6.

### T.6 P1.4 — vì sao chưa sửa, và người chọn là ai

Repo này **đã biết** khoảng trống và đã ghim nó thành hành vi đúng:

- `an_advertised_integration_tool_is_not_dispatchable_by_the_pipeline`
  (`tool_pipeline.rs:1519`) khẳng định `dispatch` trả `UnknownTool`, và
  xanh.
- Comment của nó (`:1514-1517`): *"Publication is not execution, and the
  boundary is deliberate... the pipeline refuses the call instead of accepting
  one it cannot run."*

Ranh giới đó **đúng**. Chỗ sai nằm ở chiều ngược lại: `tool_schemas()` đưa
descriptor qua ranh giới đó và **cho model thấy**. Và publication là chủ ý của
P03 — `an_integration_tool_supplied_at_construction_reaches_the_model`
(`:1373`) ghim nó, với comment *"Publication is the whole fix"*.

Nên kế hoạch tự mâu thuẫn: P03 dựng publication, P1.4 bảo gỡ nó. Hai đầu ra
thỏa đáng:

| | Sửa | Hệ quả |
|---|---|---|
| **A** | Gỡ descriptor khỏi `tool_schemas()` (đúng câu chữ P1.4) | Nhỏ, fail-closed, ship ngay. Model hết thấy plugin tool; chúng vẫn chạy qua `integration_dispatch`. Đảo test P03. |
| **B** | Thêm `Tool` bridge tới `IntegrationRuntime::dispatch` | Giữ được model view. Nhiều ngày: map `CancelToken` qua process boundary, và phải chọn ai giữ policy/approval/audit khi plugin path đã có operation + receipt riêng. Thứ tự khởi tạo cho phép (`:328` trước `:339`). |

**Đã chọn A (2026-09-29) và đã làm xong.** Không chỉ bỏ `schemas.extend`: cả
điểm tiêm `with_integration_tools` bị gỡ, vì để lại một builder đọc như "thêm
tool vào pipeline" trong khi nó chẳng thêm gì là cái bẫy cho người đọc sau.

| Việc | Ở đâu |
|---|---|
| Bỏ `schemas.extend`, trả thẳng schema của registry | `wind-adapters/src/tools/pipeline/mod.rs` `tool_schemas()` |
| Bỏ `with_integration_tools` + trường `integration_tools` | cùng file |
| Bỏ `integration_side_effect` + unit test của nó | cùng file (luật mapping được ghi lại ngay chỗ bỏ, để cầu dispatch sau không phải dò lại) |
| Bỏ tham số `integration_tools` khỏi `Tooling::build` | `wind-runtime/src/composition/tooling.rs` |
| Bỏ `let integration_tools = …` + đối số | `wind-runtime/src/composition/runtime_builder.rs` |
| Bỏ `IntegrationRuntime::tool_definitions()` | `wind-runtime/src/composition/integrations.rs` — consumer cuối đã bị gỡ, doc của nó khẳng định "so the model can be told", tức sai sau khi gỡ |

Bằng chứng:

```text
cargo check --workspace --locked --all-targets      → exit 0
cargo test -p wind-adapters --lib                    → 101 passed, 0 failed
cargo test -p wind-adapters --test tool_pipeline     → 22 passed, 0 failed, 0 ignored
python scripts/generate-capability-catalog.py --check → up to date (20 capabilities)
```

Cổng P1.4 **chuyển từ đỏ sang xanh thật, không còn `#[ignore]`**:
`every_advertised_tool_is_registered_for_dispatch` giờ chạy và pass. Trước đó
nó `#[ignore]` vì không có hướng sửa.

Bốn test ghim publication bị xoá — không phải vì sai, mà vì chủ thể của chúng
không còn tồn tại: `an_integration_tool_supplied_at_construction_reaches_the_model`,
`integration_tools_are_admitted_by_the_same_profile_gate_as_builtins`,
`an_integration_tool_cannot_shadow_a_builtin_name`,
`a_duplicate_integration_name_keeps_the_first_descriptor`. Chúng **không thể viết
lại** được, vì không còn đường nào đưa descriptor vào pipeline. Thay bằng hai
test vẫn có ý nghĩa: `a_plugin_tool_name_reaches_neither_the_schema_list_nor_dispatch`
và `a_plugin_tool_name_is_not_dispatchable_by_the_pipeline`.

Hai điều phải nói rõ, không gói trong "xanh":

1. `the_builtin_only_schema_list_is_unchanged` **trước đây là vacuous** — nó so
   `tool_schemas()` với registry, nhưng fixture lại không truyền integration
   tool nên hai vế bằng nhau sẵn. Nay không còn truyền được nữa, nên phép bằng đó
   mới thật sự là mô tả toàn bộ tập được publish.
2. `wind-runtime` có một binary đỏ **không liên quan tới thay đổi này**:
   `delegation_join_production` 7 test đỏ. Đã kiểm chứng bằng cách stash 5 file
   của phương án A rồi chạy lại: `a_dead_required_child_fails_the_parent_durably`
   đỏ **y hệt trước và sau** (cùng panic `the fan-out never finished; join notes
   so far: []`, cùng 90,16 s). Binary đó là việc delegation chưa commit của bạn
   (`tests/delegation_join_production.rs` untracked). **Mới xác minh 1 trong 7**;
   6 test kia chưa chạy đối chiếu.

Còn lại: **P2.1a** đã xong, xem T.7. **P3.2** đóng và **P3.3** xong (T.15, T.13).
**P3.1** còn một vế cổng *không quan sát được* — `stale_overwrite_incidents`, corpus
có 0 dòng `file_checkpoints` (T.12). **P2.2** đã rà xong và kết luận là **không
dựng** (T.14). **P4** chưa mở.

#### Xung đột với kế hoạch recording — cần bạn biết trước khi P2.1a mở

`docs/audit/2026-09-28/plan-completing-recording.md` **phụ thuộc chính xác** thứ
vừa bị gỡ`:

- Dòng 204: *"Cho `ToolPipeline` nhận schema từ integration host, lọc qua
  `profile_for`"* — chính là `with_integration_tools` + đoạn `schemas.extend`.
- Dòng 39: liệt kê `ToolPipeline::with_integration_tools` + wiring trong
  `runtime_builder` là một mảnh của P2.
- **Cổng P2 (dòng 208-209):** *"một test ở `wind-runtime` chứng minh model nhìn
  thấy `capture.start` trong `tool_schemas()`. Không có test đó thì P2 không
  được coi là xong."*

Sau phương án A, cổng đó **không còn đạt được**. Nhưng cổng đó vốn đã viết sai
hướng: nó đòi chứng minh model *nhìn thấy* một tool mà model *gọi không nổi* —
tức chính là bug P1.4 được đặt tên khác. Cổng chỉ đúng khi có cầu dispatch, tức
phương án B.

Hệ quả thực tế: **P2 của kế hoạch recording giờ bị chặn bởi P1.4-B**, và khi
cầu dispatch có, `capture.start` phải đi qua cùng cổng capability/policy mà
`tests/system/p03_integration_dispatch.rs` đang kiểm — không phải bằng cách
publish lại descriptor. Tôi **không** sửa `plan-completing-recording.md` vì đó
là kế hoạch của bạn, không phải của tôi; nhưng để nguyên thì nó đang mô tả một
trạng thái không còn tồn tại.

### T.7 P2.1a — nửa đúng của T.4 làm xong, nửa dựng kênh thì không cần

T.4 kêu hai việc cho P2.1a. Việc thứ hai — đổi `turn.cancel` bền vững từ *ghi
trạng thái terminal* sang *ghi request* — là đúng, và đã làm xong. Việc thứ nhất
— dựng kênh named pipe để đưa yêu cầu huỷ tới runner — thì **thừa**, và nếu làm
thì sẽ dựng một kênh không có bên nhận.

**Vì sao kênh là thừa.** T.4 dự đoán cần kênh vì hai registry
(`signal_cancel` cho chat turn, `ExecutionCancels` cho coding execution) đều
process-local. Kiểm chứng bằng cách đọc code, không phải suy đoán:

- `grep -rn "run_turn" runtime/wind-runtime/src/control/` → **0 kết quả**. Không
  tồn tại tiến trình thứ hai nào cầm turn chat.
- `Agents::chat()` (`runtime/wind-runtime/src/facade/agents.rs:109-137`) gọi
  `self.core.model.agent().run_turn(...)` tại `:130` — **ngay trong process đang
  chạy**.
- `Agents::cancel_turn` (`:156-176`) thử `signal_cancel` trước (`:161`), và chỉ
  khi trả `false` mới đi vào lệnh bền vững.

Nghĩa là: `wind cancel` chạy ở process khác (`apps/cli/src/commands/chat.rs:657`),
nên `signal_cancel` **luôn** `false` với turn chat — nhưng runner của turn chat
cũng ở process *thứ ba*, chính là process mà người dùng đang gõ. Named pipe
cần một process đứng ở `accept`; ở đây không có process nào đứng ở `accept`.
Dựng kênh nghĩa là dựng đường dẫn tới một bên nhận không tồn tại.

Số đo latency của T.4 vẫn đúng và vẫn hữu ích (nó quyết định hằng grace ở
P2.1b), nhưng nó đo *chi phí của một kênh không dùng cho đường này*.

**Cái thật sự hỏng, và đã sửa.** Runner chỉ bao giờ hỏi token trong bộ nhớ. DB bị
ghi đè `CANCELLED` dưới chân nó. Turn còn sống về mặt vật lý, chết về mặt durable;
bước model kế tiếp đổ `TurnNotRunnable`. Sửa bằng cờ bền vững, đọc lại từ một
turn vốn đã được nạp — **không tốn query thêm**:

| Việc | Ở đâu |
|---|---|
| Migration `0014_turn_cancel_requested` (thêm cột, không đụng dữ liệu cũ) | `migrations/sqlite/0014_turn_cancel_requested.sql`, đăng ký tại `wind-platform/src/database/migration.rs:89-91` |
| `TurnRepository::request_cancel` — chỉ ghi cờ, **không** chạm `state`; trả `false` nếu turn đã terminal hoặc đã có cờ (lần đầu thắng) | `wind-adapters/src/persistence/agent/turn.rs:210-229` |
| `TurnRow` mang `cancel_requested_at` + `cancel_reason` (NULL = *chưa từng* hủy, không phải "không rõ lý do") | `wind-session/src/domain/rows.rs:40` |
| `TurnSnapshot.cancel_requested` | `wind-agent/src/domain/turn_state.rs:27` |
| Cầu cờ → token, ngay sau `prepare_turn_step` | `wind-agent/src/execution/execute_turn.rs:127-143` |
| Handler `turn.cancel` viết lại: bỏ `finish_turn`, bỏ huỷ từng `model_request`, đổi event thành `turn.cancel_requested` | `wind-agent/src/cancellation/durable.rs` (viết lại toàn bộ) |
| Port `TurnTransaction::request_turn_cancel` | `wind-agent/src/ports/turn_repository/port.rs` |
| JSON của lệnh không còn trả `"cancelled": true` — giờ trả `"cancel_requested": true` | `wind-runtime/src/composition/chat_commands.rs:339-347` |

Điểm thiết kế quan trọng: sửa bằng cách **tái dùng `cancel.cancel()`**, không
phải thêm một nhánh huỷ thứ hai. Từ đó đi đúng đường `fail_response` → trạng thái
terminal + event `turn.cancelled` — cùng đường với Ctrl-C trong process. Một cơ
chế huỷ, một chỗ ghi trạng thái terminal (`turn_state.rs:113` là cổng duy nhất
vào terminal). Không có gì phải giữ cho đúng ngoài token.

**Lỗi phát hiện khi làm, đã sửa luôn.** `map_turn_row` đọc hàng bằng *chỉ số vị
trí*, nên thêm cột làm hỏng mọi reader tự liệt kê cột của riêng nó — và hỏng
*bằng dữ liệu sai*, không phải bằng lỗi compile. 8 test `g03_chat` đỏ với
`Invalid column index: 8`. Đã gom danh sách cột về một hằng `TURN_COLUMNS`
(`turn.rs:264-269`) mà `get` / `list_by_session` / `list_nonterminal` cùng dựng
SQL từ đó, để cột sau này không thể trôi lệch âm thầm nữa.

**Bằng chứng (chạy tuần tự, `--test-threads=1`):**

```text
wind-platform  --test migrations              → 7 passed
wind-adapters  --test agent_cas               → 4 passed   (2 test mới)
wind-runtime   --test g03_chat                → 12 passed
wind-cli       --test g03_cli                 → 9 passed
wind-agent                                   → 189 passed
wind-session + wind-context                   → 99 / 4 / 13 / 8 / 7 / 23
wind-runtime   --lib                          → 69 passed
wind-runtime   --test durable_runtime         → 18 passed
wind-host      --test p01_execution_lifecycle → 11 passed
wind-host      --test p02_durable_execution   → 4 passed
```

> `p01` / `p02` phải chạy qua `-p wind-host`, không phải `-p wind-runtime`: chúng
> đăng ký ở `apps/host/Cargo.toml`. Đây đúng là cái bẫy `AGENTS.md` ghi — lần đầu
> chạy `-p wind-runtime --test p02_durable_execution` báo *no test target named*,
> tức là 0 test biên dịch chứ không phải xanh.

**Còn thừa, và nói rõ để không ai đọc "P2.1a xong" thành "huỷ xong":**

1. ~~**Stream đang bay không dừng được.**~~ **Đã làm — P2.1b.**
   `agent/wind-agent/src/cancellation/in_flight.rs`: khi stream đang bay, một
   watcher đọc lại hàng `turns` mỗi 50 ms và bắn **đúng** `CancelToken` mà
   Ctrl-C trong tiến trình bắn; cầu nối huỷ của router
   (`wind-model/src/application/attempt.rs:165-188`) đã truyền token ấy xuống
   provider, nên **không có đường huỷ thứ hai** — đúng tính chất P2.1a giữ.
   `cargo test -p wind-agent --locked --test in_flight_cancel -- --test-threads=1`
   → **3 passed**. Test này đã được **mutation-check**: tắt watcher thì nó đỏ
   (`left: 0, right: 1` trên câu "the provider must be the thing that stopped"),
   còn falsifier vẫn xanh như nó phải.
   *Tần suất poll* không đoán: xem lập luận ở doc module `in_flight.rs:20-58` —
   đọc được đo (p50 4.5 µs, p99 9–16 µs trên 220 mẫu), và P2.1c đã gỡ bỏ cái
   trần `recv_timeout` từng được dùng làm sàn. **50 ms là lựa chọn, không phải sàn
   suy ra.**
2. ~~**Hằng grace chưa tồn tại.**~~ **Đã có, hai hằng.**
   `DURABLE_CANCEL_POLL = 50 ms` và `POLLER_JOIN_GRACE = 500 ms`
   (`in_flight.rs:82,94`). Grace tồn tại vì một lý do cụ thể: poller có thể đang
   *trong* `repository.turn()`, và lần đọc đó bị chặn bởi `busy_timeout` của
   SQLite (5 s, `configuration/model.rs:20`) chứ không bị gì ở đây — không có
   grace thì đường về của model step, và cả turn, sẽ đứng hình. Hết grace thì
   **detach, không block**, và detach được ghi log.
3. **Cổng interrupt p95 chưa đo.** P2.1 ghi "test dừng `cargo test` dài" — chưa
   chạy. Bảng trong T.4 mới chỉ là latency *transport*.
4. **Lỗ hổng còn lại, nhỏ hơn nhiền nhưng chưa đóng.** Một cancel ghi trong
   *cửa sổ poll cuối cùng* của một stream rồi stream trả `Ok` vẫn bị mất: watch
   rơi ở cuối `stream_model_step` và `commit_successful_response` mang
   `Finish(TurnState::Completed)` mà không hỏi token lẫn cờ. P2.1a có đúng lỗ
   đó trên một cửa sổ *rộng hơn*; P2.1b thu nó còn một chu kỳ. Đóng lỗ này nghĩa
   là dạy state machine từ chối `Finish(Completed)` khi cancel đang chờ — thuộc
   phạm vi state machine, không thuộc watch. Chi tiết ở `in_flight.rs:60-68`.

---

### T.8 P0.4b + P0.4c — đo unwind thật, và một lần đo tự thú mình sai

P2.1b viết: *"đo grace thực tế … rồi đặt hằng"*. Nhưng "grace" là hai đại lượng
khác nhau, và chỉ một trong hai tồn tại trong code. Phân tầng trước khi đo:

| Hằng | Ở đâu | Trạng thái trước P0.4 |
|---|---|---|
| Grace của **cây tiến trình** | `wind-platform/src/os/windows/launcher.rs:159` — `Duration::from_secs(5)`, trên dòng `// Wait for the tree to actually stop (bounded)` | **Tồn tại**, là hằng, và là *suy đoán* |
| Grace của **model stream** | Không có. `wind-agent/src/cancellation/durable.rs` chỉ nối cờ, không chờ | **Không tồn tại** |

Sai lầm cần ghi lại vì nó lặp lại được: `docs/codex-adoption-plan.md` §3.1 và
`agent/wind-agent/src/control/handler.rs:448-473` đều gọi đây là *đường huỷ duy
nhất* cần hằng. Đường đó (`execution_cancel` → `ExecutionCancels::signal`)
**ghi cờ rồi về ngay** — comment của chính nó ghi *"The ACK records the request; it
never claims the effect stopped"*. Không có chỗ nào đọc hằng. Nên "đặt hằng
grace" không phải chỉnh một con số, mà là **tạo ra** chỗ đọc nó.

#### T.8.1 P0.4b — unwind của turn

`runtime/wind-runtime/tests/p04_cancel_unwind.rs`. Bốn nhánh, n=20 mỗi nhánh,
Windows 11, build debug, một lần chạy tuần tự. Đo từ lúc `CancelToken::cancel()`
trả về tới lúc turn **đã terminal trên đĩa** (không phải "được báo là xong").

**Bảng dưới đo *trước* khi P2.1c dựng cancel bridge.** Không phải chi tiết trang
sức: nó là phép đo chứng minh lát 50 ms của `attempt.rs` (nay là `:208-210`) nằm
*trên* đường huỷ, và chính phép đo đó là lý do bridge được dựng. Bridge đã nằm
trong `HEAD`; số *sau* bridge được ghi ngay trong
`services/router/wind-model/src/application/attempt.rs:126-134`
(`cross_thread` p50 67.25 ms → 10.87 ms). Đọc bảng này như số hiện tại là đọc sai.

| Nhánh | p50 | p95 | p99 | max |
|---|---|---|---|---|
| `armed` — huỷ trước model step, không có stream | 1.33 ms | 2.26 ms | 2.51 ms | 2.51 ms |
| `in_flight` — huỷ ngay trong callback của stream | 11.22 ms | 16.34 ms | 16.47 ms | 16.47 ms |
| `cross_thread` — huỷ từ thread khác, dựng lúc huỷ | 67.25 ms | 76.44 ms | 76.50 ms | **76.50 ms** |
| `hot_thread` — huỷ từ thread dựng *trước* turn | 68.10 ms | 77.33 ms | 80.05 ms | **80.05 ms** |

Phần bàn giao (thời gian từ token đầu tiên tới lúc cờ được bật) là **0–12 µs** ở
mọi nhánh. Nhánh `hot_thread` sinh ra để phân biệt "có thread thứ hai" với "phải
dựng thread": nó ra 68.10 ms so với 67.25 ms của `cross_thread`, tức **chi phí là
thread chạy song song, không phải thời gian dựng thread**.

**Đo lại 2026-09-30 trên `HEAD` sau bridge**, hai lần chạy liên tiếp cùng máy:

| Nhánh | p50 (lần 1) | p50 (lần 2) | max (lần 1) | max (lần 2) |
|---|---|---|---|---|
| `armed` | 7.10 ms | 6.89 ms | 7.53 ms | 8.07 ms |
| `in_flight` | 17.13 ms | 17.17 ms | 22.50 ms | 22.61 ms |
| `cross_thread` | 16.45 ms | 16.65 ms | 22.33 ms | 22.31 ms |
| `hot_thread` | 16.41 ms | 16.52 ms | 22.57 ms | 21.83 ms |

Hai kết luận từ bảng này, và kết luận thứ nhất không dễ chịu:

* **`armed` không tái lập.** 1.33 ms ở bảng trên, ~6.9 ms ở đây, cùng mã, cùng máy.
  Nhánh này không đi qua bridge — cờ đã bật trước khi turn chạy — nên chênh lệch
  không đến từ thay đổi nào trên đường huỷ; nó là nhiễu của máy. Hệ quả thẳng:
  **đừng trích hai chữ số p50 ra làm hằng.** Cái đọc được từ bài test này là thứ
  tự giữa các nhánh, không phải giá trị tuyệt đối.
* **`cross_thread` và `hot_thread` vẫn dính nhau** (16.4 vs 16.5, chênh dưới
  0.2 ms — nhỏ hơn nhiễu), nên kết luận "chi phí là thread chạy song song, không
  phải thời gian dựng thread" vẫn đúng *sau* bridge. Phần bàn giao cờ vẫn chỉ
  11–12 µs ở hai nhánh đó.

Nguyên nhân phần dư không nằm ở chỗ nào đoán được, mà ở một hằng:
`services/router/wind-model/src/application/attempt.rs:208-210` —
`rx.recv_timeout(remaining.min(Duration::from_millis(50)))`. Vòng lặp chỉ đọc
cờ ở đầu mỗi lượt (`:200`), nên 50 ms là trần của *thời gian phát hiện*. Trần đó
không tránh được bằng cách chờ hết: khi provider trả `Err(Cancelled)`,
`attempt.rs:91-96` **cố ý không gửi event terminal**, nên không có gì đánh thức
lát `recv_timeout`. Đây chính là nửa "bọc `ModelPort::stream`" mà P2.1 yêu cầu.

> Ba dòng dẫn `attempt.rs:121-122`, `:112` và `:82-88` mà bản nháp trước ghi ở
> đoạn này đã **lỗi thời**: khối comment P2.1c chèn vào giữa file đã dịch chúng.
> Số đúng ở `HEAD` lần này là `:208-210`, `:200` và `:91-96`, đã mở ra đọc.

Hai ghi chú về code, đều đọc từ file:
- `CancelToken::wait_timeout` **có sẵn** (`core/kernel/wind-kernel/src/cancellation.rs:70-85`,
  có `Condvar`) và `wind-model` đã re-export nó
  (`services/router/wind-model/src/domain/cancel.rs:35-37`). Bản nháp trước ghi nó
  "không có caller nào trên đường stream" — **sai**, và sai theo đúng kiểu mà
  `windagent-plan-citations-go-stale` ghi lại: khẳng định đó viết *trước* khi P2.1c
  dựng bridge, rồi không được rà lại. Bridge gọi nó tại `attempt.rs:172` để chuyển
  cờ của caller sang `worker_cancel`, và vì nó condvar nên **thức ngay khi có tín
  hiệu** — không phải 50 ms. Ba tầng poll cứng vẫn còn nguyên
  (`providers/scripted.rs:243-252` ngủ 10 ms/lát, `providers/openrouter.rs:422-426`
  ngủ 20 ms), và chúng mới là thứ chi phối số đo *sau* bridge.
- `assert` trong `p04_cancel_unwind.rs` cố ý **chỉ** chặn trần 5 s, không chặn
  phân phối. Cổng latency trên máy CI dùng chung là cách tự tạo flake; giá trị của
  bài test là con số nó in ra, và hằng grace được đọc tay từ đó.

#### T.8.2 P0.4c — cây tiến trình chết sau bao lâu

`infrastructure/platform/wind-platform/tests/cancel_kill_latency.rs`. Đây là
nửa còn lại của "task chạy `cargo test` dài bị dừng đúng": một turn đang bận thì
không chỉ chờ model, nó còn chờ **tiến trình con** do tool sinh ra. Đường đó là
`ProcessBroker::run_authorized` (`runtime/security/wind-security/src/broker/process.rs:381-383`)
→ `ProcessManager::run` → `LiveProcess::wait`
(`wind-platform/src/os/windows/launcher.rs:120-170`).

**Lần đo đầu tiên của bài này sai, và số sai của nó đáng ghi lại.** Chạy 20 mẫu
không rải thời điểm huỷ, ra `p50=19.12ms max=21.69ms` — **bất khả thi** với một
đại lượng có thể lên tới 50 ms, và gần như là bằng chứng rằng *đo* sai chứ code
không nhanh. Nguyên nhân: đường spawn + observer + ngủ 100 ms mất gần như hằng
~30 ms, đẩy **mọi mẫu rơi vào cùng một pha** của chu kỳ poll 50 ms. Một mẫu đo
đúng một pha không phải là phân phối. Sửa: rải huỷ `index * 3 ms`, 20 mẫu phủ
0–57 ms, quá một chu kỳ.

Đo lại, ổn định qua hai lần chạy:

| | p50 | p95 | p99 | max |
|---|---|---|---|---|
| lần 1 | 33.06 ms | 58.76 ms | 65.00 ms | **65.00 ms** |
| lần 2 | 32.54 ms | 61.15 ms | 63.66 ms | **63.66 ms** |

Đúng hình dạng lý thuyết: chờ tới hết lát 50 ms của `launcher.rs:137`, cộng
~13–15 ms cho `TerminateJobObject` và vòng dọn `:159-169`. Con số này là **65 ms
tệ nhất quan sát được, không phải trần** — trần trong code vẫn là 5 s.

Đo lại 2026-09-30 sau khi commit `f58dfa6`, ba lần chạy: p50 **31.1 / 33.7 /
35.6 ms**, max **61.6 / 66.0 / 67.6 ms**. Cùng hình dạng, lệch ~10% — cùng một loại
nhiễu máy như `armed` ở T.8.1. Đủ để nhắc: đây là **số đo của một lần chạy trên một
máy**, không phải hằng.

Một giới hạn phải nói thẳng: tiến trình con trong bài này là `cmd /C ping -n 40`,
**không phải `cargo test` thật**. Nó cùng cơ chế (Job Object, kill-on-close, kill
cả cháu) nhưng chưa phải đúng câu chữ của cổng P2.1. Không nên đọc bảng trên là
"cổng P2.1 đã đạt".

---

### T.9 P2.1b — hằng grace: điều **không** sửa, và vì sao đó là kết quả đúng

T.4 tách P2.1 thành ba bước, và nói rõ: *"P2.1b mới chốt hằng grace. Làm 1 bước là
chọn con số không có cơ sở."* P0.4b + P0.4c ở T.8 là hai phép đo cần thiết. Trước khi
chốt, phải trả lời một câu hỏi mà kế hoạch bản 1 không hỏi: **hằng grace này ai
đọc?**

#### Kết quả: trên đường turn, không ai đọc

Tìm toàn bộ đường huỷ của một turn chat, từ Ctrl-C tới lúc `run_turn` trả về:

| Mắt xích | `file:line` | Có chờ gì không |
|---|---|---|
| Ctrl-C → token | `runtime/wind-runtime/src/interrupt.rs:15-35` | Thread poll `guard.interrupted()` mỗi **20 ms**, `cancel()` rồi `break`. Không chờ. |
| `agents.chat(...)` | `apps/cli/src/commands/chat.rs:590-599` | Gọi **in-process**, chặn trên `run_turn`. Không có vòng chờ. |
| Cancel bền vững (P2.1a) | `runtime/wind-runtime/src/control/handler.rs:448-473` | Ghi bền + `self.cancels.signal(...)` rồi `return`. Doc của chính nó: *"The ACK records the request; it never claims the effect stopped."* |

Nghĩa là: **không tồn tại một chỗ nào trên đường turn chờ turn dừng trước khi báo
xong.** Không phải "hằng số chưa được chỉnh" — không có người tiêu thụ nó. Chỉnh
`launcher.rs:159` từ 5 s xuống 1 s sẽ **không làm Ctrl-C phản hồi nhanh hơn một
mili giây**, vì không có ai đang đợi đồng hồ đó.

#### Hai hằng sự tồn tại, và vì sao chưa đụng

| Hằng | `file:line` | Nó thực sự là gì |
|---|---|---|
| `cleanup_deadline = now + 5s` | `infrastructure/platform/wind-platform/src/os/windows/launcher.rs:159` | Trần cho **Job Object dừng thật** sau `TerminateJobObject` (`:149-157`). Vượt trần thì `tree_terminated = false` và cây tiến trình bị bỏ rơi. |
| `join_deadline = now + 1s` | `services/router/wind-model/src/application/attempt.rs:284` | Trần cho **worker provider dừng thật**. Vượt trần thì `reaper.detach(handle)` — giữ permit cho tới khi worker thật sự chết (`:297-302`). |

Cả hai đều là trần **an toàn**, không phải trần **trải nghiệm**: quá trần thì
tài nguyên bị giữ lại, không phải người dùng bị chặn thêm. Cả hai đều đã có đường
thoát đo được — `tree_terminated` và sự kiện `provider.worker_detached` — nên nếu
một cái thực sự bị vượt thì đã có tín hiệu.

#### Suy ra từ P0.4b / P0.4c, có thật

> **Sửa nhãn (2026-09-29).** Bản đầu của mục này viết *"unwind của chính đường
> turn: p50 32.5–33.1 ms, tệ nhất 65 ms"*. **32.5–33.1 ms / 65 ms là số của
> P0.4c — cây tiến trình — không phải unwind của turn** (T.8.2). Unwind của turn
> là T.8.1, và nó phân theo nhánh. Lỗi này làm đảo kết luận: nó đặt cây tiến
> trình lên thành phần chi phối, trong khi cây tiến trình không nằm trên đường
> huỷ của một turn chat.

- Unwind của turn (P0.4b) theo nhánh, p50: `armed` **1.33 ms**, `in_flight`
  **11.22 ms**, `cross_thread` **67.25 ms**, `hot_thread` **68.10 ms**. Tệ nhất
  quan sát **80.05 ms** (`hot_thread`).
- Cây tiến trình (P0.4c) là một chân riêng: p50 **32.5–33.1 ms**, tệ nhất
  **65.00 ms**.
- Cái chi phối đường turn **chỉ ở hai nhánh `cross_thread` / `hot_thread`**, và
  là poll 50 ms ở `attempt.rs` (`rx.recv_timeout(remaining.min(50ms))`, nay ở
  `:199-200`; trước P2.1c là `:121-122`). `armed` và `in_flight` không trả giá
  này — chúng huỷ trên đúng luồng đang chờ trong `recv_timeout`.
- Nghĩa là nếu sau này có ai dựng supervisor chờ, hằng phải chọn theo **max của
  hai nhánh cross-thread (76.50 / 80.05 ms)**, và phần cộng thêm của cây tiến
  trình khi có tiến trình con. Hệ số an toàn vẫn phải đến từ **đo trường hợp
  ác**, không từ đo trường hợp thường. **Trường hợp thường đo rồi.**

#### Kết luận của P2.1b

**Không chốt hằng grace, vì chưa có gì đọc nó.** Việc đúng lúc này là:

1. Ghi tên hai trần sẵn có và nguồn gốc của chúng ở trên — để lần sau không phải
   đo lại để biết chúng tồn tại.
2. **Không hạ 5 s.** Hạ nó mà không đo trường hợp ác là đổi một con số an toàn
   đã chạy được thành một con số có thể để lọt cây tiến trình. Đây là loại thay
   đổi mà T.8 đã gọi tên là đo sai.
3. Điều kiện để mở lại P2.1b: **một supervisor thật sự chờ turn dừng**. Khi
   `handler.rs:448-473` bắt đầu chờ thay vì `return`, lúc đó mới có câu hỏi
   grace, và câu hỏi đó có đáp án đo được.

Đây là một kết quả **âm**, và là kết quả đúng: kế hoạch bản 1 coi P2.1b là một
việc chỉnh số. T.4 đã phá vỡ nó ra ba bước, và bước cuối hoá ra là một việc *thi
kế*, không phải một việc *hiệu chỉnh*.

### T.9b P2.1c — **cancel bridge**: đo lại sau thay đổi, và nó đã đo được

Lệnh: `cargo test -p wind-runtime --locked --test p04_cancel_unwind -- --test-threads=1 --nocapture`
(n=20 mẫu mỗi nhánh, cùng máy, cùng kịch bản `slow`).

| nhánh | p50 trước | p50 sau | tệ nhất trước | tệ nhất sau |
|---|---|---|---|---|
| `armed` | 1.33 ms | **1.38 ms** | 2.51 ms | **1.86 ms** |
| `in_flight` | 11.22 ms | **11.54 ms** | 16.47 ms | **16.67 ms** |
| `cross_thread` | 67.25 ms | **10.87 ms** | 76.50 ms | **16.39 ms** |
| `hot_thread` | 68.10 ms | **10.89 ms** | 80.05 ms | **15.89 ms** |

**Đây không phải "hoà nhẹ".** Hai nhánh cross-thread rơi **6.2×**, và 56 ms biến
mất — xấp xỉ đúng một lát 50 ms, đúng như chẩn đoán ở T.9 ("poll 50 ms ở
`attempt.rs` là thủ phạm"). Cơ chế là cancel bridge ở
`services/router/wind-model/src/application/attempt.rs:165-188`: khi token của
caller bắn, bridge gọi `worker.cancel()` **ngay**, để provider dừng thay vì
stream nốt hết lát đang chờ.

Ba điều đáng ghi lại:

1. **Chẩn đoán ở T.9 được kiểm chứng, không bị bác bỏ.** 67 ms → 10.87 ms xác
   nhận phần lớn thời gian là chờ lát 50 ms, không phải chi phí thật của
   provider. Nếu chẩn đoán sai, bridge sẽ không làm giảm gì.
2. **Hai nhánh cross-thread rơi xuống đúng sàn của `in_flight`** (10.87 / 10.89
   so với 11.54). Tức poll 50 ms **không còn là chi phí nữa** ở hai nhánh đó —
   chúng đã bằng đường huỷ trực tiếp. Mọi hằng grace phải chọn theo `in_flight`
   (tệ nhất **16.67 ms**), **không** theo con số cross-thread cũ nữa.
3. **`armed` hơi chậm hơn trước** (1.33 → 1.38 ms p50) và `in_flight` tệ nhất
   hơn (16.47 → 16.67 ms). Cả hai đều nằm trong nhiễu mẫu, nhưng nêu ra thay vì
   làm tròn đi: bridge là một thread **mới mọi request**, và hai nhánh không cần
   nó đã phải trả thêm phần nhỏ.

> **Còn trần nào.** Hằng 5 s (`CEILING`, `p04_cancel_unwind.rs:56`) **không hạ**,
> và lý do P2.1b nêu vẫn nguyên: test đo trường hợp thường, chưa đo trường hợp
> ác. `CANCEL_BRIDGE_POLL = 50 ms` (`attempt.rs:36`) vẫn còn, nhưng nó **không
> còn nằm trên đường huỷ** — nó chỉ còn là trần sống của thread bridge. Số của
> nó không còn quyết định độ trễ huỷ nữa, và đó mới là lý do đo lại đã đủ.

---

### T.10 P2.3 — commit bị từ chối thì không được báo thành công

`§0.1` đã liệt kê "ngừng nhận kết quả đến muộn sau khi turn đã huỷ" là việc
**không thuộc cancel**. Đây là việc đó.

#### Lỗi

Cửa sổ có thật và hẹp. `TurnSnapshot::ensure_runnable`
(`agent/wind-agent/src/domain/turn_state.rs:33-39`) được kiểm tra **ở đầu** một
model step, còn model thì có thể chạy vài giây sau đó. Bất cứ thứ gì làm turn
terminal trong khoảng đó — tiến trình khác, một writer cạnh tranh — đều để lại
câu trả lời tới nơi mà turn đã không còn.

Đường đi của nó đã có sẵn tín hiệu báo hiệu. `StorageTurnRepository::complete_response`
(`infrastructure/adapters/wind-adapters/src/agent/repository.rs:308-344`) so
compare-and-set **trước**, rồi trả về danh sách event **rỗng** ở cả hai nhánh từ
chối (`:322-324` state machine từ chối intent, `:342-344` thua race ở tầng SQL) —
tức **không ghi message, không ghi usage, không ghi tool call**. `CommitResult`
trả về `transition` mô tả đúng việc đó.

Và `commit.transition` **chưa bao giờ được đọc**:
`agent/wind-agent/src/execution/response_commit.rs:202` bind nó, `:203` chỉ dùng
`commit.events`, rồi `:216-222` trả `TurnOutcome::Completed` kèm một
`message_id` đã format ở `:46-50` mà **chưa từng được insert**. CLI in câu trả
lời và `exit 0` (`apps/cli/src/commands/chat.rs:386-451`) trong khi transcript
rỗng.

#### Sửa

`response_commit.rs:202-241`. Kiểm tra `!commit.transition.changed` **trước**
`direct_unusable`: nếu turn đã terminal thì "câu trả lời của bạn không dùng
được" là lý do sai, và nó giấu mất sự thật là turn đã biến mất.

> **[Cập nhật] P2.4 đã đổi hình dạng, và bản sửa ghi ở đây là bản *trước* đó.**
> Mục này lúc đầu yêu cầu trả `TurnOutcome::Failed { error_kind:
> "commit_superseded" }`. Code hiện tại trả **`TurnOutcome::Aborted { terminal_state,
> .. }`** (`response_commit.rs:243`), và lý do được ghi ngay tại `:225-231`: `Failed`
> là tín hiệu của vòng lặp coding rằng *request* chết trong khi turn còn sống — vòng
> lặp tính dead time, đẩy model và phát lại
> (`execution_loop/step.rs:366-455`). Báo một turn đã chết bằng `Failed` là gửi cả
> ba thứ đó vào chỗ không còn lắng nghe. `error_kind "commit_superseded"` **không
> tồn tại** ở bất kỳ đâu trong crate. Test cũng đổi tên và nay **chủ động đỏ** nếu
> `Failed` quay lại (`deadline_probe.rs:1360-1363`).

**Không đụng `failure_commit.rs`** (`:109-142` có cùng hình dạng). Lý do: nó trả
`outcome` đã là `Failed`/`Cancelled` sẵn, không bao giờ báo thành công, nên không
có "thành công ma" để sửa. Cái mất đi là việc *caller không biết commit bị bỏ* —
một hạng mục riêng, không phải P2.3.

#### Bằng chứng

Hai tầng, vì một tầng không đủ: tầng agent chứng minh *báo cáo* đúng, tầng DB
chứng minh *không ghi gì*.

| Tầng | Test | Chứng minh |
|---|---|---|
| Agent | `agent/wind-agent/tests/deadline_probe.rs::a_superseded_completion_aborts_and_stores_nothing` (`:1334`) | CAS thua ⇒ `Aborted` với `terminal_state == Cancelled` (`:1350-1359`), không có message `assistant`, không có `turn.completed`; và **đỏ nếu** trả `Failed` (`:1360-1363`) |
| Agent (vòng coding) | `deadline_probe.rs::a_superseded_coding_turn_reports_an_abort` (`:1400`) | nửa còn lại của P2.4: `CodingOutcome` phải là abort, không phải `Failed` |
| DB | `infrastructure/adapters/wind-adapters/tests/stale_commit.rs::a_stale_completion_on_a_cancelled_turn_writes_nothing` (`:285`) | turn vẫn `CANCELLED`, 0 message, request vẫn `STREAMING`/`committed=false`/`response_json` NULL/`finished_at` NULL, `commit.events` rỗng |

`stale_commit.rs` có thêm test đối chứng
(`a_fresh_completion_on_a_running_turn_still_commits`) — không có nó thì test kia
có thể xanh vì lý do sai: một commit **luôn** không bao giờ ghi.

**Test đỏ trước khi sửa**, không phải suông:
`Completed { message_id: "msg_probe_1", finish_reason: "stop", committed: true, .. }`
— đúng cái message id ma như mô tả.

Một việc phát sinh ngoài dự kiến, đáng ghi: **fake trong `deadline_probe.rs` sai
theo hướng ngược với production.** Nó push message *trước* khi nhìn transition, và
push vô điều kiện — đúng thứ tự ngược của `repository.rs:308-344`. Đó là lý do
`message_id` ma này chưa từng bị bắt ở bất kỳ test nào của file. Đã sửa fake cho
khớp hợp đồng thật; 12 test cũ của file vẫn xanh.

---

---

### T.11 P2.4 — `TurnAborted`: một kết quả đúng, và một kết quả â tôi đoán sai

Kế hoạch ghi: *"Tách `TerminalError` khỏi abort → `TurnComplete{error}` vs
`TurnAborted{reason}` | Renderer phân biệt 2 tone; test cho cả hai."* Chưa tồn tại
`TerminalError`; cái thực sự tồn tại là `TurnOutcome` — 3 biến thể, không serde, 9
match site ở `chat.rs` và 6 ở `wind-agent`.

#### Việc thật: `Failed` đang gánh hai nghĩa

Sau T.10, đường direct đã có một trường hợp mà `Failed` mô tả **sai**: turn đã
terminal bởi người khác, câu trả lời tới muộn, không ghi được gì. Với biến thể
`Failed`, cả hai nghĩa sau rơi vào một nhánh:

1. **request chết, turn còn** — đúng nghĩa, và là tín hiệu mà coding loop dùng để
   tính dead-time, nudge mô hình và thử lại.
2. **turn đã đi** — không có gì để thử lại, không ai đọc nudge.

Đó đúng là ranh giới `TurnComplete{error}` / `TurnAborted{reason}` mà P2.4 nói, và
nó **nằm ngay trong code sẵn có**, không cần dựng `TerminalError` mới.

#### Đã làm

Thêm hai biến thể, cùng mang `terminal_state` để bên gọi **gọi tên** trạng thái thay
vì đoán:

| Kiểu | Vị trí | Ý nghĩa |
|---|---|---|
| `TurnOutcome::Aborted` | `agent/wind-agent/src/execution/execute_turn.rs:69-75` | turn đã terminal, câu trả lời không ghi được |
| `CodingOutcome::Aborted` | `agent/wind-agent/src/execution/execution_loop.rs:106-111` | turn coding đã terminal, run không còn việc gì để làm |

Bề mặt phải sửa: `step.rs:366-392` (không `finalize` — không viết terminal thứ hai
lên một cái đã có), `chat.rs:369-391` (tone thứ ba), `chat.rs:435-450` (JSON
`"status": "ABORTED"`), `chat.rs:485-503` (exit), `tooling.rs:502-527`,
`control/execution.rs:475-486` (status `"ABORTED"`), `delegation/worker.rs:266-286`.

**Không thêm exit code mới.** `docs/contracts/errors.md` §4 đóng băng ánh xạ tại
P30. Nên `exit_for_turn` rẽ theo trạng thái thật của turn: `CANCELLED` → 12,
còn lại → 14 (`CONFLICT`, cùng họ với `TURN_ALREADY_ACTIVE`/`VERSION_CONFLICT`).

#### Kết quả đo được: tổn hại là **báo cáo**, không phải thử lại

Bản nháp của test coding khẳng định loop sẽ *gọi lại model* trên một turn đã chết.
Đo bằng cách tạm đặt `Failed` vào chỗ của `Aborted` rồi chạy: **model được gọi đúng
một lần, transcript không hề có nudge.** Lý do nằm ở hai chỗ:

- Một response đi tới `commit_successful_response` mà có nội dung nhìn thấy được
  thì **luôn** committed — assembler commit ngay ở nội dung nhìn thấy đầu tiên
  (`services/router/wind-model/src/streaming/assembler.rs:144-146`).
- `request_failure_with_cost` trả `EndTurn` ngay lập tức cho một response đã
  committed (`agent/wind-agent/src/execution/request_recovery.rs:366-371`), nên
  loop dừng, không tính dead-time, không nudge, không viết terminal thứ hai (cái đó
  còn bị chính state machine chặn nữa).

Nói cách khác: **P2.3 một mình đã an toàn trên đường coding.** Cái còn lại đúng là
cái quan trọng với người vận hành: turn bị huỷ giữa chừng, câu trả lời hoàn toàn
lành, mà báo `[failed]` và **exit 70 (INTERNAL)**. Không ai phân biệt được "mô hình
chết" với "ai đó đã huỷ turn này".

#### Bằng chứng

`agent/wind-agent/tests/deadline_probe.rs`:

- `a_superseded_coding_turn_reports_an_abort` — đường coding. **Đỏ trước khi sửa**:
  đặt `Failed` tạm vào, test đỏ với
  `a turn cancelled out from under a healthy answer is not a failed turn: Failed { reason: "the turn reached CANCELLED before this answer could be recorded" }`.
- `a_superseded_completion_aborts_and_stores_nothing` — đường direct, đỏ tương tự.

Cả hai còn giữ assertion `model.call_count() == 1` và "không có message người dùng
thứ hai", dù fixture này **không tạo được** trường hợp phá chúng. Chúng ở lại vì
rẻ, và vì chúng là cái sẽ đỏ trước tiên nếu một hình dạng response tương lai tới
đường này mà chưa committed.

14/14 test trong `deadline_probe.rs` xanh.

---

### T.12 P3.1 — bốn tầng **đã có sẵn trong code**; chỉ còn cái cổng đo

§3.2 dựng bốn tầng bảo đảm cho việc ghi file và giao cổng
`precondition_repeat_rate ≈ 0` + `stale_overwrite_incidents = 0`. Đọc lại từng
tầng trên cây hiện tại:

| Tầng | Yêu cầu của §3.2 | Thực tế | `file:line` |
|---|---|---|---|
| 1 | Bỏ `create` khỏi hợp đồng | **xong ở P1.1** — schema chỉ còn `path`/`content`/`expected_hash` | `mutate.rs:95-107` |
| 2 | Lỗi stale phải **có hướng dẫn** | **có** — nhánh stale mang hash hiện tại và tên `read_file` làm lối ra | `mutate.rs:78-81` |
| 3 | Re-validate ngay trước khi ghi (TOCTOU) | **có** — `revalidate_paths` chạy ngay trước side effect, sau gate policy | `tools/pipeline/execution.rs:301-308` |
| 4 | Nói rõ mức atomicity | **có** — "a failure between writes reports the exact PARTIAL state instead of claiming atomicity" | `mutate.rs:258-261` |

Nghĩa là **P3.1 không còn việc code nào**. Bản 1 vẽ ra một khoảng trống đã được lấp
từ trước; cái còn lại là đo.

Hai việc phát sinh:

1. **§3.2 trích sai đường dẫn.** Nó ghi `revalidate_paths` ở
   `runtime/wind-security/.../execution.rs:303-308`. Thư mục đó không còn
   `execution.rs`; hàm đã ở
   `infrastructure/adapters/wind-adapters/src/tools/pipeline/execution.rs:301-308`
   — trùng số dòng, khác cây. Đã sửa trong §3.2.
2. **Cổng đo: một đỏ *khi gộp* nhưng ngày gần nhất bằng 0, một không quan sát
   được — và không còn gì bị key chặn.** Bản trước ghi hai cổng này *"chỉ tồn tại
   trong tài liệu này; đo chúng cần chạy 12 task qua benchmark, mà key đã bị thu
   hồi (401 từ 2026-09-28)"*. Cả hai vế đó đã lỗi thời, và mục 3 ngay dưới đã
   mâu thuẫn với nó. Tình trạng thật:
   `precondition_repeat_rate` **đỏ khi gộp** — 0,130 (13/100), `met: false`; còn
   `stale_overwrite_incidents` **không quan sát được**, chứ không phải đỏ:
   corpus có **0 dòng** `file_checkpoints`, nên `value: null`, `met: null`, và
   caveat của chính file nói rõ *"KHÔNG có nguồn bằng chứng cho cột này"*.
   **Coi `0` là "đạt" là đọc sai** — nó là "không quan sát được". Hai cổng này cần
   **hai lý do khác nhau**, không gộp.

   **Đính chính quan trọng (2026-09-30): cái đỏ ấy là vết của một bug đã sửa.**
   Tách `precondition_repeat_rate` theo ngày (commit `da4c9c9`, dùng `created_at`
   của `tool_operations`):

   ```text
     2026-09-16   lặp  7/22   = 0,318
     2026-09-27   lặp  7/72   = 0,097     <- p43-abs-path
     2026-09-30   lặp  0/2    = 0,000     <- ngày mới nhất
   ```

   87/100 sự kiện đến từ **ba run cũ**: `p43-abs-path` (68), `p37-union-30` (13),
   `p37-union-smoke` (6). `p43-abs-path` chính là run dùng để chẩn đoán lỗi
   absolute path — 68 lần `PRECONDITION_MISMATCH` ở đó là **triệu chứng của lỗi
   đang sửa**, không phải hành vi còn tồn tại. Bỏ ba run đó: 1/13 = 0,077.

   **Nhưng tôi không kết luận "cổng đạt".** `n = 2` ở ngày gần nhất không đủ để
   lập một tỉ lệ. Đây là **nợ đo**, không phải bug đỏ — khác hẳn với cổng hồi quy
   `lost_work_turns`, vốn có mẫu số lớn và cần **≥3 lần chạy** mới tin.

   Vế cổng *không* cần benchmark vẫn giữ nguyên: *"một test cố tình sửa file giữa
   đọc và ghi phải bị bắt"* — làm được ngay, và đã xanh.
3. **Cổng đã đo được một lần — và con số đo trên một bề mặt tool đã bị bỏ.**
   `benchmark_runs/gates.json` ghi `precondition_repeat_rate = 0.141`: 14 lần dư
   trong 99, theo khoá `(turn_id, tool_id, arguments_hash)` (`harness/measure_gates.py:103-113`)
   — tức *cùng một lệnh với cùng tham số* bị gọi lại trong cùng turn. Trước khi
   dùng số này, phải hỏi nó đo cái gì. Truy vấn lại corpus (223 db) cho ra:
   **79/99** lỗi mang thông điệp *"… already exists; expected_hash is required to
   replace it"*, **20/99** mang *"… does not exist but an expected_hash was
   supplied"*, và **0** mang bất kỳ thông điệp nào của code hiện tại. Cả hai thông
   điệp đó đã bị P1.1 thay: bản ở `mutate.rs:82-85` và `:73-76` nêu *đường thoát*
   (`read_file` rồi truyền `content_hash`, hoặc `edit_file`) — đúng thứ mà bản cũ
   thiếu, và chính comment ở `mutate.rs:55-62` kể lại 22 lần gọi lặp sinh ra từ
   việc thiếu câu đó. Nên cổng này đang đo **hành vi của một bề mặt tool không còn
   tồn tại**. Cổng vẫn chưa xanh, nhưng lý do là dữ liệu cũ chứ không phải thiếu
   tầng: **đừng trích 0.141 ra làm bằng chứng rằng tầng 1–4 ở trên chưa đủ.** Cần
   một lần benchmark trên code hiện tại mới lấy được số có nghĩa.

#### Cổng đo: **đã đóng**, và nó dạy một điều về hình dạng lỗi

Vế cổng *không* cần benchmark đã có test:
`a_file_changed_between_read_and_write_is_caught_and_not_overwritten` và cặp
đối chứng `a_fresh_hash_still_writes_and_replaces_the_file`
(`infrastructure/adapters/wind-adapters/tests/tool_pipeline.rs`). Chạy:
`cargo test -p wind-adapters --locked --test tool_pipeline -- --test-threads=1`
→ **25 passed, 0 failed**, exit 0.

> **Một chỗ tôi đoán sai khi viết test, đáng ghi lại.** Bản đầu của test khẳng
> định một lần từ chối sẽ trả về `Ok(Completed(Failed))`. Đọc lại đường thật thì
> sai: `execute_authorized` **trả `Err(ToolError::PreconditionChanged)`**
> (`tools/pipeline/execution.rs:373-382`) sau khi đã ghi receipt thất bại, còn
> `Ok(Completed(Failed))` là hình dạng của **từ chối chính sách**
> (`tools/pipeline/mod.rs:334-341`). Nhầm hai hình dạng đó là nhầm "file đổi" với
> "chính sách chặn" — và đó đúng là thứ cho phép một lần ghi cũ bị trình lành một
> lần từ chối sạch. Đã viết lại theo `expect_err` + so khớp
> `PreconditionChanged`, và thêm một khẳng định bền vững nữa: operation sau khi
> bị từ chối phải ở `FAILED` với lý do ghi trong ledger nói tên file đã dịch
> chuyển — không phải để lại `PENDING` để replay.

---

### T.13 P3.3 — hai trường "có dữ liệu nhưng không ai đọc" là **cùng một dữ liệu**

§5 nói: `active_files` và `observations` đều có dữ liệu mà pack không đọc, và đề
nghị nối `observations` vào pack. Đọc tới tận gốc thì có một điều §5 không nói, và
nó làm thay đổi khuyến nghị.

Cả hai được dựng từ **cùng một vòng lặp** trên `self.files`
(`agent/wind-agent/src/execution/working_set_tracker.rs:221-236`):

```rust
let file_state = |entry: &FileEntry| ContextFileState {
    path: entry.path.clone(), detail: entry.detail.clone(),
    succeeded: entry.succeeded, mutating: entry.mutating, hash: entry.hash.clone(),
};
ContextWorkingSet {
    active_files:  self.files.iter().map(file_state).collect(),          // tất cả
    changed_files: self.files.iter().filter(|e| e.mutating).map(file_state).collect(),  // tập con
    observations:  self.observations(),                                  // cùng tập, bỏ hash
    …
}
```

Và hai kiểu đích gần như trùng nhau
(`agent/wind-agent/src/ports/context_port/vocabulary.rs:107-129`):
`ContextFileState { path, detail, succeeded, mutating, hash }` so với
`ContextObservation { path: Option<String>, detail, succeeded, mutating }` —
**cùng bốn trường, `observations` chỉ mất `hash` và làm `path` thành tuỳ chọn.**

Hệ quả: nối **cả hai** vào pack là render cùng một bảng hai lần. Còn
`changed_files` thì là một bộ lọc `mutating` của `active_files` — pack đang đọc
một tập con thay vì tập đầy đủ.

**Khuyến nghị, khác với §5:** nối **`active_files`** (mang `hash`, và thay thế
được `changed_files` bằng một cờ `mutating`), và **không** nối `observations`.
Nối `observations` sẽ tăng token mà không thêm thông tin nào `active_files` chưa
có.

Cổng của §5 — *mỗi section có dữ liệu khi có nguồn, rỗng hợp lệ khi không* — vẫn
đúng, và vẫn cần đo `cost_per_success` trước/sau. Không đo được thì không đánh
dấu xanh. Nhưng lý do vướng **không phải key**: `gates.json:65-71` ghi `cost_usd
0,0147666` trên 2751 dòng usage, `value: null` vì *"không có task đạt để lấy mẫu
số"*. Vướng là **tử số bằng 0** — cần một task đạt, tức cần agent mạnh hơn, không
cần credential.

#### P3.3 xong, và nó kéo theo một lỗi tầng dưới mà bản sửa pack **không** chạm tới

Nối `active_files` vào pack chỉ sửa được phía **pack**. Trong lúc sửa, đọc tiếp
đường dữ liệu phía trên thì thấy một lỗi tệ hơn, ở `WorkingSetTracker`:

`working_set()` **không lưu** `changed_files` — nó *lọc* ra từ list phẳng `files`
theo `mutating == true` (`working_set_tracker.rs:224-229`), còn `record()` là
retain-by-path + push_back nên **last-write-wins trên cả hai trường**. Hệ quả: một
turn *sửa `a.rs` rồi đọc lại `a.rs`* — đúng cái một agent nên làm — làm entry
`mutating: true` bị thay bằng `mutating: false`, và `changed_files` thành rỗng.
Chuỗi hậu quả chạy tới tận cổng hoàn tất turn:

```text
working_set_tracker.rs:224-229   changed_files rỗng
  -> execution_loop/complete.rs:29-34   changed_paths = []
    -> verification/targeted.rs:32       targets_for_changed([])
      -> targeted.rs:56-58               criteria.is_empty() -> None
        -> targeted.rs:15-16             "effectful task without verification"
```

Nó **fail-closed**, không phải pass sai — nhưng một file thật sự đã đổi thì turn
không hoàn tất được, và vì *đọc lại sau khi sửa* là hành vi phổ biến nhất nên nó
không hiếm, chỉ là **im lặng**. Hai điều đáng ghi:

- **Ingress kia không dính.** `wind-context` `apply_observation` chỉ ghi
  `changed_files` khi `observation.mutating` (`working_set/mod.rs:237-240`), nên nó
  an toàn. Hai ingress cùng tên, khác hành vi — đó là lý do dễ tưởng đã an toàn.
- **Fix P3.3 không cứu được.** Union ở tầng pack không phục hồi được thông tin đã
  bị xoá ở tầng trên; trên đường tracker, `changed_files` vốn *đã là* filter của
  `active_files`.

**Đã sửa** (user duyệt 2026-09-30): `record()` cho `mutating` thành **dính** —
`entry.mutating || entry cũ cùng path có mutating` — còn mọi trường khác vẫn
last-write-wins, nên `detail` vẫn cập nhật thành `"read ok"` và lần đọc không mất
tác dụng. Danh sách vẫn **một entry mỗi path** theo hợp đồng, vì `observed_file`
(`:121`) và cách pack render một section mỗi file đều dựa vào điều đó.

Ba test mới trong `working_set_tracker.rs`, và **mutation-check là bằng chứng**:
đưa `record()` về last-write-wins thì `reading_a_file_back_does_not_erase_the_edit_
that_producing_it` và `a_restart_keeps_the_file_the_turn_edited_and_read_back` **đỏ**
(`left: 0, right: 1`) trong khi **8 test cũ vẫn xanh** — tức bộ test có sẵn **không
thể** bắt được lỗi này. Test thứ ba là **đối chứng**
(`a_file_that_was_only_ever_read_is_not_a_changed_file`): không có nó thì cách sửa
"cho mọi file thành mutating" cũng đạt, và cổng hoàn tất turn sẽ nhận một
`changed_files` chứa *mọi* file turn từng nhìn vào.

`restore()` chỉ đọc `active_files`, không đọc `changed_files` — điều đó chỉ đúng
**vì** `mutating` dính, nên phụ thuộc này được ghi vào doc của `restore` để không ai
xoá nhầm.

---

### T.14 P2.2 — phần lớn cái "cần xây" **đã có**, và nó là **từ chối**, không phải tiếp tục

Bản 1 và §0.1 đều hàm ý P2.2 là việc phải dựng. Đọc lại trên cây hiện tại thì
không đúng nghĩa đó: cơ chế WA01.P1.T3/T4 **đã có và đã nối vào `chat`**. Phần
còn thiếu là phần khác, và **không** còn mục nào trong mục này bị key chặn nữa —
T.17 là chỗ ghi đính chính đó, kèm chuỗi bốn lỗi trong harness đã dẫn tới kết luận sai.

**Đã có:**

| Việc | `file:line` |
|---|---|
| Khởi động: mọi model request chưa terminal bị đánh dấu interrupted, **không** thử lại | `agent/wind-agent/src/recovery/reconciliation.rs:17-39` |
| Bản ghi cố ý mang `completion_receipt: false` | `reconciliation.rs:26` |
| Bên gọi tự chứng minh điều kiện trước khi resume | `runtime/wind-runtime/src/facade/agents.rs:40-105` |
| Từ chối nếu turn còn model request chưa terminal — "another runtime may own it" | `agents.rs:62-75` |
| Từ chối nếu còn tool operation chưa giải quyết, hoặc đang chờ approval | `agents.rs:76-98` |
| Ba trạng thái chưa giải quyết: `Dispatching` \| `Dispatched` \| `OutcomeUnknown` | `composition/recovery.rs:127-134` |
| Chuyển bền vững, từ chối hồi sinh turn đã terminal | `termination_policy.rs:85-118` |
| `chat` gọi nó rồi chạy lại vòng lặp | `agents.rs:126-136` |

**Hình dạng của cái đã có: đây là một lời từ chối, không phải một lần resume.**
Doc-comment tự nói (`agents.rs:40-43`): ưu tiên fail với lý do hữu hạn thay vì
đặt cược một effect trùng. Một operation `Succeeded` là *đã giải quyết*, nên nó
**không** chặn resume (`composition/recovery.rs:127-134`) — và sau khi resume,
vòng lặp chạy lại từ transcript, không mang nhớ gì ngoài transcript.

**Còn thiếu, và đây mới là P2.2 thật:**

1. ~~**Không có fault injection theo điểm commit.** Failpoint duy nhất là *một
   điểm*~~ — **SAI, đã rút lại (2026-09-29).** Bản đầu của mục này nói cơ chế
   fault injection gần như không có, chỉ một điểm ở
   `facade/agents.rs:317-321`. Đếm lại thì ngược lại: `FaultPoint`
   (`infrastructure/platform/wind-platform/src/database/fault.rs:9-40`) có
   **14** điểm có tên, đặt đúng ranh giới commit thật, và **cả 14 đều đã có test
   crash**:

   | Nhóm | Điểm | Test |
   |---|---|---|
   | Biên transaction (A1–A4) | `before_begin`, `after_mutation`, `after_event`, `after_commit` | `apps/cli/tests/crash_recovery.rs:115-186` |
   | Ghi artifact | `after_artifact_temp`, `after_artifact_write`, `after_artifact_rename` | `crash_recovery.rs:220-260` |
   | Đường model | `after_model_request`, `after_first_model_token`, `after_provider_completed` | `apps/cli/tests/g03_cli.rs:448-472` |
   | Đường tool | `after_tool_effect` | `apps/cli/tests/p33_windows_acceptance.rs:495` |
   | Coding execution | `before_accept_commit`, `after_accept_commit`, `after_verify_before_terminal` | `tests/system/p01_execution_lifecycle.rs:387,445,590`; `p02_durable_execution.rs:494` |

   Kèm một chi tiết làm nó dùng được thật: `crash_if` gọi `std::process::abort()`
   (`fault.rs:75-80`), tức **không** unwind, không cleanup — đúng đường recovery
   của một tiến trình bị giết, chứ không phải một `Err` bình thường.

   **Hệ quả cho lịch trình, và nó đáng kể.** Cổng *"lỗi tại từng điểm commit"*
   của P2.2 **đã được phủ** bởi test có sẵn. Không cần dựng harness. Cái còn
   lại là **kiểm** 14 test đó đã khẳng định *phần nào* — và phần nào chúng chỉ
   chứng minh là "sống sót" chứ không phải "không lặp effect". Ví dụ
   `a4_crash_after_commit_persists_state_and_retry_is_duplicate`
   (`crash_recovery.rs:146`) **có** khẳng định lần lặp là duplicate, tức nó đã
   đúng tiêu chuẩn của P2.2; còn các test artifact chỉ khẳng định trạng thái file
   còn nhất quán. **Việc cần làm là rà, không phải xây.**
2. **Hàng request không mang dấu vết effect.** `ModelRequestInfo` chỉ có
   `{request_id, session_id, turn_id, state}`
   (`agent/wind-agent/src/ports/turn_repository/records.rs:43-48`). Câu hỏi
   "request này đã phát sinh effect chưa" — vế thứ hai trong bảng ở §0.1 — **không
   trả lời được từ hàng đó**.
3. **Không có dedup effect ở mức tool call khi resume.** Đây là vế thứ tư, và nó
   *phụ thuộc* vế thứ ba: có resume thì phải có dedup, không có dedup thì resume
   chỉ an toàn khi từ chối — mà `chat` đang resume.

#### Kết quả rà: 14 test đó đã khẳng định **gì**

| Nhóm | Test khẳng định | Có phải chuẩn P2.2? |
|---|---|---|
| A1–A4 | rollback/forward của transaction; A4 khẳng định lần lặp là **duplicate** (`crash_recovery.rs:146`) | **có** — ở mức command |
| Artifact ×3 | trạng thái file còn nhất quán qua temp→write→rename | không — chỉ "sống sót" |
| Model ×3 | request bị gián đoạn được đánh dấu `model.request.interrupted` và **không** thử lại (`g03_cli.rs:472-475`) | một nửa — có đánh dấu, chưa có effect trace |
| **`after_tool_effect`** | effect **đã xảy ra**, operation thành `OUTCOME_UNKNOWN` (`unknown_operations == 1`), và **bản sửa của người dùng được giữ** qua hai lần mở lại runtime (`p33_windows_acceptance.rs:501-518`) | **có, đủ cả hai nửa** — không lặp effect, và không đè lên thay đổi của người |
| Coding execution ×3 | "classified, never replayed" (`p02:494`), delivery `reconstructed` + `verification_evidence` (`p01:582+`) | **có** — nó *dựng lại từ bằng chứng*, không phải chạy lại |

**Điểm quan trọng nhất của vòng rà:** điểm nguy hiểm nhất — khe giữa side effect
và receipt — **đã có test riêng và nó đã đúng tiêu chuẩn P2.2**. Tôi đoán đây là
khe lớn nhất; hoá ra nó là khe đã được bịt.

**Cái thật sự còn lại, sau khi rà xong:**

1. **Dấu vết effect trên hàng request** (vế 2). Đây là thứ `after_tool_effect`
   chứng minh bằng cách đọc *operation*, chứ không phải bằng cách đọc *request* —
   nên câu hỏi "request này đã phát sinh effect chưa" vẫn không trả lời được, và
   nó là câu hỏi mà `chat` cần để quyết định có phát lại hay không.
2. **Dedup ở đường `chat` tái vào**, không phải ở đường crash-recovery. Cơ chế
   sẵn có phân loại operation sau khi crash rồi **từ chối** resume. Nhưng `chat`
   gọi nó rồi chạy lại vòng lặp từ transcript. Nếu vòng lặp phát ra *cùng* một
   tool call, thì nó chạy lại — và không có gì ở trên chặn. Đây mới là khe thật,
   và nó **khác** khe mà 14 test đã phủ.

**Hệ quả về lịch trình — ước lượng của bản 1 đã sai, và sai theo hướng tệ.**
Bản 1 (và bản đầu của mục này) ghi P2.2 là **3–5 ngày**, phần lớn cho việc dựng
harness fault injection. Harness đó **đã có**. Cái thật sự còn lại là:

| Việc | Tình trạng | Bằng chứng / quy mô |
|---|---|---|
| Rà 14 test crash hiện có xem cái nào đã khẳng định "không lặp effect" và cái nào chỉ nói "sống sót" | **xong** | `after_tool_effect` (`p33_windows_acceptance.rs:495-518`) đã khẳng định **cả hai vế**: effect đã xảy ra, operation thành `OUTCOME_UNKNOWN`, bản sửa của người dùng sau crash còn nguyên qua hai lần mở lại runtime |
| Thêm dấu vết effect vào hàng request (vế 2) | **chưa, và tôi khuyên chưa** | xem bên dưới — cấp operation đã có, cấp request thì **chưa có người dùng** |
| Dedup effect mức tool call khi resume (vế 3) | **đo xong** | khe thật thu hẹp còn **legibility** (approval lặp không báo trùng), không phải double-effect. Sửa: truy vấn đường nóng. Tiền đề *"chưa biết `chat` có thật sự lặp `tool_call_id` không"* **đã được đo**: **0 lặp** trên 3298 `model_tool_calls` / 3236 `tool_operations` / 2699 `tool_results`, `databases_with_repeats: []` (`tool_call_id_repeats.json`). Nhưng đó là *"chưa quan sát thấy"*, **không** phải *"chứng minh không thể xảy ra"* — nên lý do "chưa đáng trả giá" còn đứng vững hơn trước, không yếu hơn |
| `lost_work_turns = 0` trên 12 task × ≥3 lần | **đo rồi, còn thiếu ≥3 lần** | **không còn bị key chặn.** Đã đo trên corpus: `eligible 161, value 0, met: true` (`gates.json:7-12`) — 161 turn đủ điều kiện, rộng hơn nhiều so với 12 task × 3 lần. Campaign `mimo12-r1-20260930` (T.17) là lần 1; muốn gọi là **ổn định** thì còn 2 lần nữa |

#### Vế 2: vì sao tôi dừng ở đây thay vì dựng migration

Có một chỗ lệch giữa cái bản kế hoạch gọi là "dấu vết effect trên hàng request" và
cái thực tế: **dấu vết effect đã có, ở cấp operation.** `ToolOperationState` có
`OUTCOME_UNKNOWN` (`0004_tool_runtime.sql:20`), `list_may_have_side_effects`
(`persistence/tooling/operation.rs:191`) dùng nó để tìm operation cần đối chiếu
lại, và test `after_tool_effect` kiểm tra đúng đường đó.

Cái *thật sự* thiếu là **lớp gộp ở cấp request**: `model_requests`
(`0003_model_gateway.sql:6-30`) không có cột effect nào, và `tool_operations` cũng
không lưu `model_request_id` — dù `CanonicalToolCall` có mang nó
(`wind-tooling`). Nên giữa "một request" và "một effect" hiện chỉ có
`(session_id, turn_id)`.

Tôi **không dựng** lớp gộp đó, vì chưa tìm ra người dùng của nó:

- Cơ chế recovery hiện tại quyết định ở **mức operation**, và nó đã có test.
- Một cột `model_request_id` hay cờ effect trên `model_requests` **không ai đọc**
  thì nó là cột chết — cùng kiểu với `test_attributes` mà repo này đã dính phải
  xoá.
- Thứ từng là chỉ dựa chắc chắn nhất vào nó là cổng `lost_work_turns = 0`. **Cổng đó
  đã được đo và đạt mà không cần cột này** — `eligible 161, value 0, met: true`
  (`gates.json:7-12`) — vì nó đọc ở cấp operation. Nên vế 2 **không còn thậm chí một
  người dùng giả định**, và lý do "chưa dựng" mạnh hơn chứ không yếu hơn.

Nên đây là **một quyết định thiết kế còn treo**, không phải một hạng xây đang chờ
tôi. Khi nào `chat` tái vào thật sự cần phân biệt "request này đã có effect" ở
mức request, thì nó mới trở thành việc — và khi đó nên gắn nó luôn với vế 3, vì hai
vế dùng chung một câu hỏi.

Cái nguy hiểm tiềm ẩn là vế 3 — nhưng **phải nói đúng mức**, và bản trước nói quá:
*"vế 3 là vế làm cho `chat` hiện tại không an toàn"* là một tuyên bố về **hiện
trạng** mà tôi **không đứng sau**. Lý do: một turn `chat` hiện tại **không đi tới
được đường tái vào** (T.17 §17.8 — `execute_turn.rs:104` truyền cứng
`coding_step = false`, nên `transition.rs:25-38` trả `Complete` chứ không
`WaitForTools`, và nhánh dispatch không mở). Cái mà vế 3 canh **chưa xảy ra** với
code đang chạy.

Nó là rủi ro **khi đường tái vào được bật lại** — ví dụ khi ai đó đổi `coding_step`
thành `true` cho coding turn, hoặc thêm một bước resume — chứ không phải khiếm khuyết
đang tồn tại. Cơ chế sẵn có là một lời từ chối: nó chặn resume khi còn operation chưa
giải quyết. Một operation đã `Succeeded` được coi là đã giải quyết nên không chặn,
và transcript ghi lại kết quả đó — nên *về mặt lý thuyết* nó không lặp. Chỗ **chưa**
được bảo chứng là khi một effect **đã xảy ra nhưng chưa được ghi**, tức đúng cái khe
giữa side effect và receipt — và đó cũng chính là `after_tool_effect`. Vì vậy vế 1
(rà) và vế 3 (nối) là **một việc**, không phải hai: rà cho biết `after_tool_effect`
đang khẳng định gì, và câu trả lời quyết định dedup phải bám vào đâu — **trước** khi
ai đó bật lại đường tái vào.

Ước lượng còn lại: ~~**1–2 ngày**, không phải 3–5~~ → **rút hẳn, xem ngay dưới**.
Vế *"một nửa trong số đó không làm được nếu key vẫn bị thu hồi"* cũng rút: key không
chết, và một lần chạy có model thật **đã diễn ra** (`cred-check-2`, rồi
`mimo12-r1-20260930`) — T.17 ghi chuỗi lỗi launcher dẫn tới kết luận sai đó.

> **Sau khi rà tiếp cả vế 2 và vế 3, con số 1–2 ngày này coi như đã hết hạn** —
> không phải vì đã làm xong, mà vì **phần còn lại đều là quyết định còn treo chứ
> không phải việc đang chờ**. Vế 2 không dựng vì **không còn người dùng nào**, kể cả
> cổng `lost_work_turns = 0` — cổng đó đã đo và đạt mà **không cần** cột này
> (`eligible 161, value 0, met: true`, `gates.json:7-12`). Vế 3 không dựng vì
> **tiền đề đã đo, và nó ra 0 lặp** (3298 / 3236 / 2699 dòng, `tool_call_id_repeats.json`)
> — tức *"chưa biết `chat` có lặp không"* không còn là lý do; chỉ còn lại cái giá
> của một truy vấn đường nóng, và đó là **cái giá của một quyết định**, không phải
> của một hạng việc.
>
> Nói cách khác P2.2 **không còn việc kỹ thuật nào tôi có thể làm một mình**; nó
> đang chờ **một quyết định thiết kế** (có dựng lớp gộp cấp request hay không), và
> lần chạy thứ hai và thứ ba cho cổng `lost_work_turns` — không còn chờ một lần
> chạy có model thật.

#### Vế 3, rà tiếp: **ba mảnh ghép đã có, không mảnh nào được nối với nhau**

Đoạn trên nói vế 3 "là vế nguy hiểm" và "chưa biết phải bám vào đâu". Đã đi tìm.
Câu trả lời: các mảnh **đã tồn tại đầy đủ**, chỉ là không ai nối:

| Mảnh | Ở đâu | Tình trạng |
|---|---|---|
| Khóa idempotency | `tool_results.tool_call_id` có `UNIQUE` — `migrations/sqlite/0004_tool_runtime.sql:73`; thêm index không-duy-nhất trên `tool_operations(tool_call_id)` ở `:36` | **đã khai** |
| Hàm tra cứu | `ToolResultRepository::get_by_call` — `persistence/tooling/result.rs:49-64` | **có, không ai gọi** |
| Chỗ cần gọi nó | `ToolPipeline::dispatch` — `tools/pipeline/mod.rs:271-290` | **không hỏi** |

Ba dòng đó là cả câu chuyện:

1. **`dispatch` không hề tra cứu.** Nó resolve tool (`:255-262`), rồi **tạo
   `operation_id` tuần tự mới** (`:271-273`) và persist (`:290`). `tool_call_id`
   được **chép vào** hàng (`:274`) nhưng **chưa bao giờ được đọc** để quyết định
   "call này đã chạy chưa". Không có đường nào từ `call.tool_call_id` tới
   `tool_results`.

2. **Hàm tra cứu tồn tại mà không có production caller.** `get_by_call` là cách
   duy nhất trong repo hỏi "tool call này đã có kết quả chưa". Người gọi duy
   nhất là `tests/tool_ledger.rs:245` — **một test**. Một test chứng minh được
   hàm viết đúng; nó không chứng minh được đường sản xuất gọi tới.

3. **`UNIQUE(tool_call_id)` là máy phát hiện muộn, không phải chốt chặn.** Ràng
   buộc nằm ở `tool_results` — tức *sau* khi thân tool đã chạy xong. Insert ở
   `result.rs:29-45`, và khi trùng thì nó thành `StorageError` (`:45`).

**Và vế 3 này tôi đã đo, không chỉ luận.** Lần đọc đầu tôi kết luận: "dispatch lần
hai đã chạy effect lần thứ hai rồi mới hỏng ở khâu ghi kết quả". **Sai — thiếu
một chặng.** Test `re_dispatching_the_same_tool_call_id_runs_the_effect_again`
(`tests/tool_pipeline.rs`, xanh) đo được chuỗi thật:

| Bước | Điều xảy ra |
|---|---|
| 1 | Dispatch lại cùng `tool_call_id` → **operation thứ hai** `op_…06` và **approval request thứ hai** `apr_…07`. `tool_call_id` và `arguments_hash` y hệt, nhưng không hàng nào trong ledger nối hai cái. |
| 2 | Thân tool **chưa** chạy (`runs == 1`) — mutation phải qua approval, nên nó *đậu lại*. |
| 3 | Người dùng duyệt `apr_…07` → thân tool **chạy lần hai** (`runs == 2`), `reentry.txt` = `run-2`. |
| 4 | **Chỉ đến đây** `UNIQUE constraint failed: tool_results.tool_call_id` mới nổ, ở `result.rs`. |

Nên hình dáng thật **tốt hơn** một nửa so với đoán của tôi, và **tệ hơn** nửa kia:

- **Tốt hơn:** effect lặp không tự động xảy ra. Với mọi tool có side effect
  thật — `WorkspaceMutation`, `Process`, `Network` — có một chốt approval
  đứng giữa, và nó **giữ**. `ReadOnly` thì effect vô hại theo định nghĩa, và
  chỉ nó mới hỏng ở khâu insert.
- **Tệ hơn:** `UNIQUE` bảo vệ *bảng kết quả*, không bảo vệ *effect*, và nó nổ
  **sau**. Khe thật không phải "lặp im lặng" — nó là **lặp không ai nhìn thấy
  là lặp**: hai approval request, hai id khác nhau, không mối nào trong ledger
  cho người duyệt biết cái thứ hai chính là cái họ vừa duyệt. Người dùng bấm
  duyệt hai lần cho *một* hành động, và giữa hai lần bấm không có gì báo
  "bạn vừa duyệt cái này rồi".

Đó là khe **legibility**, không phải khe **double-effect** — và nó hẹp hơn đáng
kể so với một bản kế hoạch dựng chốt chặn. Đắt hơn: sửa nó vẫn là một truy vấn
trên đường nóng, cho *mọi* tool call.

Còn một điều chặn việc thiết kế, và nó là tiền đề chứ không phải chi tiết:
**`chat` tái vào có thật sự phát lại *cùng* một `tool_call_id` hay không.** Id được
đúc hai chỗ theo hai cách: `IdKind::ToolCall` cấp dần cho mỗi call từ wire
(`services/router/wind-model/src/streaming/assembler.rs:447`), còn đường agent thì
lấy nguyên `row.call_id` từ response của provider
(`agent/wind-agent/src/execution/tool_step.rs:415`). Nếu provider sinh id mới cho
call mới — điều thường thấy — thì cả `get_by_call` lẫn `UNIQUE` đều trượt, và
dedup bám `tool_call_id` là dedup trên một khoá không bao giờ lặp.

**Tiền đề này đã đo được một phần, và phần đó không trả lời câu hỏi.** Trên toàn bộ
traffic đo được: **0 lặp** — 3298 `model_tool_calls` / 3298 distinct, 3236
`tool_operations` / 3236 distinct, 2699 `tool_results` / 2699 distinct,
`databases_with_repeats: []` (`benchmark_runs/tool_call_id_repeats.json`).

Nhưng con số 0 đó **gần như chắc chắn sẽ là 0 vì một lý khác**: một turn `chat`
hiện tại **không tái vào** (T.17 §17.8 — `execute_turn.rs:104` truyền cứng
`coding_step = false`, `transition.rs:25-38` trả `Complete` chứ không
`WaitForTools`). Nên corpus **không chứa biến cần đo**; nó xác nhận `tool_call_id`
là duy nhất ở mọi lần chạy bình thường, và **không** nói gì về lần tái vào. Đây là
khoảng trống của một phép đo, không phải kết quả của nó.

**Vì vậy tôi chưa dựng chốt chặn.** Đổi lại là một truy vấn trên **đường nóng**
cho *mọi* tool call, để phòng một sự kiện chưa được chứng minh là xảy ra. Đây là
nơi mà kế hoạch P3.2 dạy một bài học và ta nên áp dụng ngay: **đo trước, sửa sau**.

Có một điểm tôi phải sửa so với bản trước: nó nói phép đo *"cần traffic thật, tức là
cần key còn sống"*, và gắn cả việc này vào mấy chỗ bị key chặn. **Key không còn
chặn gì** (T.17). Nhưng phép đo **vẫn không làm được**, vì lý do đã đổi hoàn toàn:
không phải thiếu credential, mà là **sự kiện cần đo không xảy ra** — turn `chat`
không tái vào, nên không có traffic nào để đếm. Chờ thêm campaign cũng không sửa được;
số trial chạy thêm chỉ ra thêm nhiều lần chạy bình thường hơn.

Vậy thứ tự đúng là:

- (a) **Không chờ traffic thật — tạo ra sự kiện.** Dựng một ca fault injection buộc
  turn phải tái vào, rồi đếm `tool_call_id` lặp trên đó. Đây là việc **kỹ thuật
  thuần túy**, không cần provider, và nó là cách duy nhất đo được biến mà corpus
  đang thiếu.
- (b) Nếu lặp, khóa bám `tool_call_id` là đủ — `get_by_call` và `UNIQUE` đã sẵn.
- (c) Nếu không lặp, khoá phải là `(tool_id, arguments_hash, session)` — và lúc đó
  phải trả lời thêm câu: chặn lặp có phải chặn cả lặp *chủ ý* không.

Cho tới khi (a) chạy, đây vẫn là **một quyết định thiết kế còn treo** — và khác
với trước, nó **không còn bị gì chặn cả**, kể cả credential.

---

### T.15 P3.2 — trước khi sửa vòng lặp, đo xem có đáng sửa không; và ba vế cổng đã rõ tình trạng

§3.3 dựng thiết kế (nhóm read-only liên tiếp, call effectful làm barrier) và nói
đúng rằng nó **chưa làm** (`tool_step.rs:107-114`). Về tính đúng đắn thì thiết kế
đó an toàn: bốn tính chất chặn parallelization toàn cục — cửa sổ duplicate bị vô
hiệu, gate P21.2 đọc working set, ngân sách theo revision, `WaitingApproval` bỏ
rơi phần còn lại — đều được giữ **chính vì** call effectful vẫn là barrier.

Còn "có đáng làm không" thì §3.3 **chưa có số**, và con số đang mang là không
đúng. `tool_step.rs:81-83` đo ~40,5 ms mỗi call trên một `std::thread::sleep`
40 ms **do chính probe tự chọn**. Không tool read-only nào ngủ. Song song hoá một
giấc ngủ tổng hợp chỉ chứng minh thread chồng được giấc ngủ.

Bên kia sổ sách cũng chưa ai đo, và nó cũng thật: `ToolDispatch::dispatch_call`
là trait method **sync** (`agent/wind-agent/src/ports/tool_port.rs:35-41`), nên
một nhóm chạy song song phải dùng `std::thread::scope` và trả một lần spawn +
một lần join cho mỗi nhóm.

**Đo trước, sửa sau.** Đã thêm một probe vào
`infrastructure/adapters/wind-adapters/tests/tool_pipeline.rs`
(`the_cost_of_a_read_only_call_is_measured_against_the_cost_of_overlapping_it`)
đo trên pipeline thật, cây thật: một dispatch read-only serial tốn bao lâu, một
`thread::scope` x4 + join tốn bao lâu, và tỉ lệ giữa hai. Probe **không** assert
rằng thắng — nó assert rằng cả hai vế đều là số đo thật, vì một số 0 ở vế nào
đó nghĩa là probe đã ngừng đo và mọi kết luận rút ra đều nói về cái không.

Probe còn đo thêm một đường thay thế mà bề mặt tool **đã có sẵn**: `read_files`
nhận tới 20 đường trong một call (`batch.rs:44-56`). Bốn lần đọc có thể là một
dispatch thay vì bốn, **không có rủi ro đồng thời nào**. Nếu dẹp bằng cách gộp
call cũng tốt bằng dẹp bằng cách chồng, thì câu trả lời của P3.2 là đổi prompt /
bề mặt tool, không phải sửa vòng lặp.

#### Đã đo (25/25 xanh, `tool_pipeline.rs`)

12 mẫu mỗi vế, sau một lần gọi không tính thời gian (lần chạm đầu tiên vào handle
và page cache không phải chi phí của tool):

| vế | trung bình |
|---|---|
| `read_file` × 4, **bốn lần gọi riêng** | **7.675 ms** |
| `read_files`, gộp 4 path vào **một** call | **3.186 ms** |
| `read_files`, một path (để lấy mẫu đối chứng) | 4.357 ms |
| `search_files` | 22.999 ms |
| `thread::scope` ×4 + join (overhead một nhóm) | **0.137 ms** |

Ba kết luận, theo đúng thứ tự mức chắc chắn:

1. **Song song hoá đáng làm.** Overhead một nhóm 4 là 0.137 ms; `read_file` đắt
   gấp **14×**, `search_files` gấp **168×**. Chênh lệch này xa ngoài nhiễu mẫu, nên
   phía *có đáng* thì rõ.
2. **Nhưng gộp call đã thắng, và thắng không cần thread.** Bốn lần `read_file`
   riêng tốn 7.675 ms; gộp vào một `read_files` tốn **3.186 ms** — nhanh hơn
   **2.4×**. Đáng chú ý hơn: gộp **4** path còn *rẻ hơn* gộp **1** path
   (3.186 so với 4.357, tức 0.73×), vì chi phí cố định của một dispatch lấn át
   chi phí của file thứ hai trở đi.
3. **Vậy thứ tự đúng của P3.2 là gộp trước, chồng sau.** `read_files` đã nhận 20
   đường; đẩy bốn lần đọc rời thành một call là thay đổi ở **prompt / bề mặt
   tool**, không đụng `execute_tool_batch`, không sinh thread, không có tính
   chạy nào để việc song song hoá phá. Song song hoá vẫn đáng làm cho
   `search_files` (23 ms, 168× overhead) — nhưng đó là một nhóm *ít gọi, mỗi
   call nặng*, khác hẳn nhóm *nhiều gọi, mỗi call nhẹ* mà §3.3 đang mô tả.

> **Giới hạn của số này, nói thẳng.** Một lần chạy, Windows, page cache ấm, đọc
> chính những file test vừa ghi. Các *hệ số* (14×, 168×, 2.4×) xa ngoài nhiễu nên
> **chiều** kết luận là chắc; **con số tuyệt đối** thì không mang sang máy khác
> và không nên ai đem ra làm hằng. Chạy lại trước khi dùng làm căn cứ định
> ngưỡng.
>
> **Tần suất thật: đã đo, và nó làm lộ rằng con số đẹp nhất ở trên chỉ đúng ở
> một nghĩa lỏng.** Các số trên là chi phí *khi đã gọi*; còn đây là số lần *đủ điều
> kiện* để gộp. Đo trên corpus `benchmark_runs/` — **223 db, 3.218 tool call**,
> script `benchmark_runs/harness/measure_read_grouping.py`. Cố tình **không** gộp
> `artifacts/evidence/*/fixtures/`: đó là db fixture tổng hợp của test, không phải
> lưu lượng thật. Có hai cách đếm, và chúng cho hai câu trả lời rất khác nhau:
>
> | Cách đếm | Nhóm có ≥ 2 | Lệnh nằm trong nhóm gộp được | / tổng tool call |
> |---|---|---|---|
> | **A. Mọi lệnh `READ_ONLY`** | 159/428 nhóm (37,1%) | 587/856 (68,6%) | 18,2% |
> | **B. Chỉ nhóm liên tiếp toàn `read_file`** | 62/260 nhóm (23,8%) | 141/339 (41,6%) | **4,4%** |
>
> **Chỉ B mới là câu hỏi quyết định.** `read_files` nhận đúng `{path, symbol?,
> start_line?, max_bytes?}` với `additionalProperties: false`
> (`tools/concrete/batch.rs:41-61`), nên `grep_text`, `search_files`,
> `git_status`, `repository_tree` không mang *một đường dẫn file* và **không gộp
> được**. Hình dạng corpus khớp đúng phỏng đoán đó: 856 lệnh read-only gồm
> `read_file` 339, `repository_tree` 213, `search_files` 132, `grep_text` 79,
> `git_status` 47, `read_files` 36 — tức **~60% read-only thuộc loại không gộp
> được**, và chính chúng đã làm cái nhóm 28 lệnh trong bảng phân bố ở trên trông
> như một cơ hội lớn.
>
> **Đọc số B:** 141 lần `read_file` trên 3.218 lệnh. Không phải "nhiều". Trần 20
> file/call (`batch.rs:25`, cưỡng chế ở `:104-108`) không bao giờ chạm — nhóm
> `read_file` dài nhất toàn corpus là 7 — nên **mọi** nhóm ≥ 2 đều gộp được trong
> *một* call, không phải phải tách.
>
> **Hệ quả cho thứ tự ưu tiên — và nó xác nhận kết luận (3) ở trên bằng số, thay vì
> bằng phỏng đoán.** 4,4% là phần đã có sẵn đường gộp. Nhánh *song song hoá* không
> còn gần như gì để cải thiện: không phải vì nó chậm, mà vì **hiếm quá để đo**.
> Đổi lại, đây là bằng chứng định lượng cho việc chỉ sửa **một dòng mô tả** ở mục
> kế tiếp: biến bốn lần đọc rời thành một call là *toàn bộ* cái gộp được, không cần
> đụng `execute_tool_batch`, không sinh thread, không có tính chạy nào để bị phá.
>
> **Còn nợ đúng một thứ, và nó không đo được bằng trace.** Tần suất thì đã đo xong.
> Nhưng liệu model *có thực sự gộp nhiều hơn sau khi đọc dòng mô tả* thì trace
> không trả lời được — nó cần một lần chạy có model thật. **Lý do chặn đã đổi: key
> không chết** (T.17), và traffic thật đã có. Cái còn nợ bây giờ là tôi **chưa chạy**
> phép so trước/sau — không phải không chạy được. Xem mục ngay dưới.

#### Nửa "bề mặt tool" của câu trả lời: đã làm, và **chưa đo được tác dụng**

Kết luận ở trên nói: gộp call thắng, và nút thắt không nằm ở vòng lặp mà ở chỗ
**model không biết** có sẵn cách gộp. Đã kiểm: `read_files` có mặt trong **code**
ở `latency_probe.rs:95` và `working_set_tracker.rs:73,361` (nhánh trả về một mục
đọc cho *mỗi* thành viên batch), cộng `apps/cli/src/commands/tooling.rs:39,56` cho
lệnh CLI — nhưng **không có một câu nào trong prompt** bảo model rằng nó tồn tại.
`read_file` mô tả chỉ là *"Read a workspace file with byte range, hash and truncation
metadata."*

Đã sửa `tools/concrete/read.rs:37-39` để mô tả trỏ sang `read_files` và nói rõ một
call mang được 20 đường (giải thích lý do nằm ở comment ngay phía trên, `:28-36`).
Một dòng, không đụng `execute_tool_batch`, không sinh thread, không có tính chạy.

> **Cái này chưa đo và không được tính là đã đạt.** Số 7.675 ms / 3.186 ms là
> **chi phí pipeline**, đo thật. Nhưng *model có thực sự gộp nhiều hơn sau khi đọc
> dòng mô tả đó* thì chưa có bằng chứng nào. Ghi vào đây là để không ai đọc lại
> rồi tưởng nó đã được chứng minh.
>
> **Trạng thái nợ đã đổi, và đổi theo hướng dễ hơn.** Bản trước ghi phép đo này
> *"cần key còn sống"* — vế đó sai: key sống (T.17), và hai lần chạy có model thật
> đã tạo ra traffic. Việc còn nợ bây giờ là **một phép so trước/sau**, không phải
> một lần chạy. Điều kiện tiên quyết của nó: phải biết corpus đã đo ở trạng thái
> **trước** hay **sau** `read.rs:37-39`; tôi **chưa xác lập** điều đó, nên ở đây không
> có con số nào. Nếu corpus chứa cả hai trạng thái thì phép so là tự nhiên; nếu
> không thì cần thêm một lần chạy ở trạng thái gốc.

#### Ba vế cổng còn lại, đã kiểm bằng đọc

`cargo test -p wind-adapters --locked --test tool_pipeline -- --test-threads=1`
→ **28 passed, 0 failed**, exit 0, không warning. (Con số cũ trong bản plan trước là
27; chạy lại ở phiên này mới là 28 — có một test đã được thêm.)

| Vế cổng của §3.3 | Tình trạng |
|---|---|
| Bốn test tuần tự-hóa hiện có vẫn xanh | **Có đủ 4**, ở `tool_step/latency_probe.rs:523, 557, 623, 668` — thứ tự dispatch, cửa sổ duplicate, gate đọc working set, và đảo thứ tự đổi verdict. Cả bốn **đã chạy xanh** trong regression sau P2.4 (`wind-agent` exit 0), nhưng chúng xanh theo nghĩa đen: chưa có bản song song hoá nào để chúng chứng giám. Xanh ở đây là "chưa vỡ", không phải "đã giữ". |
| Test ledger có `DISPATCHING` **cho từng call trước effect** | **Đã viết và xanh**, `the_ledger_is_marked_dispatching_before_the_tool_body_runs`. Nó đọc hàng của chính nó **bên trong thân tool** — cửa sổ duy nhất có thể làm thứ tự sai. Cơ chế nó ghim: `execute_authorized` commit `Authorized → Dispatching` + marker của attempt trong một transaction ngay trước side effect (`tools/pipeline/execution.rs:178-263`). Test cũ `crash_after_dispatch_becomes_outcome_unknown_without_replay` chỉ kiểm **chiều ngược lại** (hậu trạng → `OUTCOME_UNKNOWN`), nên nó không bắt được thứ tự. |
| Test resume sau restart với batch đang chờ approval | **Đã viết và xanh**, `a_pending_approval_is_resumable_by_a_pipeline_that_did_not_create_it`. Nó dựng **một `ToolPipeline` thứ hai** trên cùng storage với **mọi đồ vật cộng tác dựng lại** (registry, policy, sandbox, process manager, clock, approval service) — chỉ `Arc<Storage>` là dùng chung. Trước khi có quyết định, pipeline thứ hai phải trả `WaitingApproval` **với đúng `approval_id` đọc từ ledger** và không ghi file; sau quyết định thì hoàn tất và file được ghi **đúng một lần**. `approvals_persist_through_restart` (`:1255`) vẫn còn nguyên và vẫn đúng, nhưng nó đọc hàng `PENDING` từ **chính fixture đó** — nên "restart" trong tên của nó không diễn ra, và test mới là thứ làm cho cái tên ấy thành thật. |

Có một test thứ năm trong cùng file,
`a_batch_of_tool_calls_costs_the_sum_of_their_latencies` (`:474`), và nó **không
thuộc** nhóm bốn. Nó là phép phủ định của giả định: nó assert một batch toàn-read
tốn ít nhất `N × sleep`. Bản song song hoá phải **làm nó đỏ** — đó là cách duy
nhất chứng minh thay đổi có tác dụng. Nếu nó vẫn xanh sau khi sửa, thì sửa
không làm gì và bốn test kia xanh chỉ chứng minh là chưa động vào.

Nghĩa là P3.2 không chỉ thiếu phần code. **Hai vế cổng bị thiếu là test, và thiếu
ngay bây giờ** — chúng không đòi hỏi gì phải chạy trước. Đó là việc làm được
ngay, và nên làm trước cả phần song song hoá, vì hai test đó là thứ giữ thiết
kế đúng khi ai đó sau này thực sự động vào `execute_tool_batch`.

---

#### Lần chạy 2026-09-30, sau P2.1b + P3.3 — **1 đỏ, và nó là lỗi môi trường đã biết**

Ba crate, tuần tự, `--all-features -- --test-threads=1`:

| crate | binary | passed | failed | ignored |
|---|---|---|---|---|
| `wind-context` | 6 | 136 | 0 | 0 |
| `wind-agent` | 8 | 237 | 0 | 1 |
| `wind-adapters` | 32 | 309 | **1** | 1 |
| **tổng** | **46** | **682** | **1** | **2** |

Test đỏ: `windows_sandbox::appcontainer_token_has_no_network_capability_sids` —
`whoami` trả `-1073741502` (`STATUS_...`) bên trong AppContainer, assert ở
`windows_sandbox.rs:139`. **Đỏ y hệt lần ghi trước, cùng một nguyên nhân, không
phải hồi quy.** Ba crate còn lại xanh sạch, gồm cả `in_flight_cancel` (3) và
`context_pack` (18).

> **Tự thú một lỗi trong chính cách tôi tổng hợp — đáng ghi vì nó gần như làm tôi
> báo xanh sai.** Lần đầu tôi chạy nền có gắn `head -30` vào pipeline. `wind-adapters`
> có **32** binary, nên 5 dòng cuối — gồm chính dòng `FAILED` kia — bị `head` cắt
> mất, và bảng tổng hợp ra **"0 failed"**. Tôi gần ghi 682/0 vào đây. Chỉ chạy lại
> `windows_sandbox` một mình mới lộ ra mâu thuẫn, và chạy lại không giới hạn mới
> ra 32 binary / 1 failed. **Số "0 failed" từ một pipeline có `head` là số không
> tồn tại** — cùng họ với lỗi đếm `... FAILED` khi job còn đang chạy ở trên.

### T.16 Regression — **không xanh**, và hai binary đỏ: một là WIP của bạn, một là **môi trường**

Một lần chạy tuần tự sau P2.4, ba crate, `--test-threads=1`:

| crate | kết quả |
|---|---|
| `wind-agent` + `wind-model` + `wind-router` + `wind-cli` | **exit 0**, 0 failed |
| `wind-adapters` | exit 101 — **một** test: `windows_sandbox::appcontainer_token_has_no_network_capability_sids` (đã biết là có sẵn từ trước, `whoami` trả `-1073741502` bên trong AppContainer; assert ở `windows_sandbox.rs:139`) |
| `wind-runtime` | exit 101 — **50 binary, 322 passed, 7 failed**. Hai binary đỏ: `delegation_join_production` (**1 passed; 6 failed**, 481,03 s) và `g04_e2e` (**10 passed; 1 failed**). |

> **Sửa một con số tôi đã ghi sai:** bản ghi trước của mục này nói delegation đỏ
> **7/7**. Con số đúng là **6/7** — `a_rejection_re_queues_with_feedback_in_the_next_prompt`
> **xanh**. Tôi đếm nhầm từ các dòng `... FAILED` lúc job còn đang chạy, thay vì
> đọc dòng `test result:` cuối cùng. Đây đúng là loại sai lệch `AGENTS.md` cấm, và
> nó do tôi tự làm nên tôi tự sửa.

Lần chạy này dùng `--no-fail-fast`, nên nó **đóng được khoảng trống bằng chứng** mà
bản ghi cũ tự nhận là chưa có: trước đây `cargo test -p wind-runtime` dừng ở binary
đầu tiên đỏ và các binary còn lại — gồm `p04_cancel_unwind`, `g02`, `g03` — **chưa
từng được xác nhận trong một lần chạy tuần tự nào**. Giờ đã xác nhận: trừ 7 test
dưới đây, phần còn lại của `wind-runtime` xanh.

#### Binary 1: `delegation_join_production`, 6/7 đỏ — WIP của bạn, không phải hồi quy

1. **File test là `??` (chưa track), nên chưa từng vào CI.** Nó không có lịch sử
   xanh nào để phá.
2. **Cả 6 test đỏ với cùng một dấu vết: không có gì được dispatch.** Notes rỗng
   (`the_durable_parent_completes_after_the_runtime_is_dropped`), verifier không
   vào turn (`the_driver_thread_returns_before_the_verdict_exists`,
   `a_verifier_cannot_fork_and_the_recursion_stops_there`,
   `a_superseded_verdict_does_not_complete_a_re_dispatched_parent`), và
   `wait_idle` hết giờ (`a_parent_that_may_not_spawn_runs_as_a_plain_turn`). Đó là
   triệu chứng của một fan-out **không khởi động**, không phải của một turn body
   trả sai.
3. **Cảnh báo thứ hai, mạnh hơn:** nhiều test trong số đó dùng kịch bản
   `accepting()` mà **cả hai con đều thành công** — và chúng vẫn đỏ. Kịch bản
   không sai được; đường chạy thì hỏng.
4. **Nhánh `Aborted` tôi thêm cho P2.4 không nằm trên đường đó.** Nó nằm trong
   `impl SubAgentTurn for AgentLoopTurn`. `AgentLoopTurn` chỉ là turn mặc định,
   dựng ở `runtime/wind-runtime/src/delegation/runtime.rs:156`; `set_turn`
   (`:189-191`) thay nó, và `turn_for` (`:363-364`) đọc `core.turn` **lúc
   dispatch**. Test gọi `set_turn` (`delegation_join_production.rs:436`) **trước**
   lần pump đầu (`:453`), nên `AgentLoopTurn::run` không bao giờ chạy.

Điểm 4 là luận điểm mạnh, nhưng nó là **luận điểm trên file:line, không phải một
phép thử đã chạy** — tôi chưa thí nghiệm loại bỏ thay đổi rồi chạy lại, vì việc
đó đòi gỡ luôn biến thể `CodingOutcome::Aborted` mà P2.3/P2.4 vừa thêm vào
`wind-agent`, tức phải gỡ cả một mảng việc khác. Nếu ai cần bằng chứng thực
nghiệm, đó là cách làm, và nó **rẻ hơn nhiều so với một lần chạy 510 s**.

#### Binary 2: `g04_e2e` / `e2e_06_cancel_terminates_a_running_process` — **không phải hồi quy, và tệ hơn: test này không đo được gì**

Đây là test **duy nhất** tôi lo là do P0.4–P2.4 của mình, nên nó được điều tra
riêng. Đỏ tất định **3/3 lần**, mỗi lần 0,63 s — không phải flake.

Triệu chứng: mong đợi `CodingOutcome::Cancelled`, nhận `Completed` với
`tool_calls: 1, model_calls: 2`; tool call duy nhất được ghi là chính lệnh verify
`findstr /C:ready verify.txt exited 0`.

**Số đo đáng chú ý nhất là `tool_calls: 1`.** Kịch bản `g04-cancel-process`
(`infrastructure/adapters/wind-adapters/src/providers/scripted_scenarios.rs:373-380`)
phát ra **hai** lần gọi tool: một `exec` rồi một verify. Nhưng chỉ **một** tool
call được ghi, và nó là verify. Lệnh `exec` **chưa bao giờ chạy** — nó bị chặn
trước khi sinh tiến trình, nên turn đi thẳng tới model call thứ hai ("Done.") rồi
commit `Completed`, tất cả trong ~100 ms, trước khi cancel 500 ms kịp tới.

**Giả thuyết đầu tiên của tôi — "notepad là app GUI nên máy này không mở được" —
đã bị thực nghiệm bác bỏ.** Đo trên máy này:

```text
where.exe notepad     → C:\Program Files\Git\usr\bin\notepad (stub), System32\notepad.exe
Start-Process notepad → FAILED: "the system cannot find all the information required"
```

Nên tôi dựng một biến thể dùng tiến trình **console** (`ping -n 60 127.0.0.1`, không
cần desktop, chạy thật ~60 s) và chạy lại. **Nó đỏ y hệt**: cùng `tool_calls: 1,
model_calls: 2`, cùng 0,63 s. Không có desktop là **không phải** nguyên nhân, vì
một tiến trình console dài thật cũng không chạy. (Biến thể đó đã bị gỡ lại — để lại
nó là config chết không ai dùng.)

**Giả thuyết còn lại, mạnh hơn nhiều: `exec` bị chính sách từ chối vì sandbox.**
Policy của test đặt `hard_deny_sandbox_unavailable = true`
(`g04_e2e.rs:106-124`). `SandboxService::available_for_operation`
(`runtime/security/wind-security/src/sandbox/preflight.rs:287-295`) trả `false`
khi preflight không hỗ trợ, `PipelineConfig` đưa cờ đó vào `PolicyInput.sandbox_available`
(`tools/pipeline/mod.rs:298-303`), và `exec` là tool `spawns_process` nên đi vào
đúng nhánh đó. Cùng lần chạy còn log `state=UNAVAILABLE` cho một capability khác,
cùng dấu hiệu host thiếu cơ chế sandbox.

> **Giả thuyết này chưa được xác nhận, và tôi không xác nhận được nó trong phiên
> này.** Cách kiểm chứng duy nhất là đặt `hard_deny_sandbox_unavailable = false`
> trong một bản sao của test — tức **tắt một kiểm soát bảo mật**. Bộ phân loại quyền
> đã chặn, và chặn đúng: đó là thay đổi hành vi bảo mật, không phải thao tác kiểm
> thử thường. Tôi đã gỡ toàn bộ thay đổi thay vì đi vòng. **Cần bạn quyết định** nếu
> muốn xác nhận.

Điều đó **không** làm thay đổi kết luận về kế hoạch, và kết luận đó giờ **mạnh
hơn** chứ không yếu hơn:

1. **Cơ chế cancel có sẵn và đúng chỗ.** `step.rs:110-118` kiểm tra
   `cancel.is_cancelled()` ở đầu **mỗi** vòng và `finalize(TurnState::Cancelled)`.
   Không thiếu, không bị tôi sửa.
2. **17 test cancel khác trong cùng lần chạy đều xanh**, gồm hai test tôi viết:
   `p04b_cancel_unwind_is_measured_end_to_end` và
   `g03_durable_turn_cancel_records_a_request_and_leaves_the_state_alone`, cùng
   `g03_cancellation_stops_the_stream_and_leaves_a_usable_session` và
   `cancel_vs_complete_terminal_invariants`.
3. **Diff của tôi trên đường này là thuần thêm.** `execution_loop.rs` và
   `step.rs` chỉ *thêm* biến thể `Aborted` và nhánh xử lý; `turn_state.rs` và
   `caller_tx.rs` chỉ *thêm* trường `cancel_requested` và `request_turn_cancel`.
   Thay đổi duy nhất là sửa thật (`durable.rs`, 28 thêm / 29 xoá) nằm trên đường
   `turn.cancel` của tiến trình khác — mà test này hủy bằng `CancelToken` in-process
   (`g04_e2e.rs:552-560`), **không đi qua** `request_turn_cancel`.
4. Dòng tôi sửa trong `scripted_scenarios.rs` là `write_file` của kịch bản
   `created.txt`, không liên quan `g04-cancel-process`.

**Nhưng có một hệ quả đáng lo hơn nhiều, và nó không thuộc phạm vi tôi sửa được:**
`e2e_06` trên host này **không hề kiểm tra huỷ** — nó đi từ "tool bị chặn" tới
"Completed" rồi đòi `Cancelled`. Cùng cơ chế đó có thể làm sai ở **CI** nếu CI cũng
thiếu sandbox. Một test cancel E2E phải **phát biểu trước** rằng nó đã thật sự spawn
tiến trình — ví dụ khẳng định `tool_calls >= 2` trước khi khẳng định kết quả — nếu
không nó chỉ đang kiểm tra một thứ không liên quan. **Đó là một lỗ hổng thật trong
bộ test, không phải một hồi quy**, và nó cần người quyết định về chính sách sandbox
trước khi sửa.

**Tuyệt đối nói rõ mức bằng chứng:** `tool_calls: 1` và hai lần chạy (GUI rồi
console) là **đo**. Phần "chính sách từ chối vì sandbox" là **luận điểm trên
file:line, chưa xác nhận bằng phép thử**. Tôi cũng **chưa** chạy lại test ở HEAD để
đối chiếu, vì làm vậy trong working tree này sẽ đụng WIP delegation của bạn;
`git worktree` một bản HEAD là cách đúng. **Cho tới lúc đó, kết luận của tôi
là: test này đỏ vì máy này không chạy được notepad, không phải vì thay đổi của
tôi — và tôi không coi nó là xanh.**

#### Vì sao tôi không sửa delegation

`runtime/wind-runtime/src/delegation/` có **5 file `M` (~450 dòng) + 2 file `??`**
(`join_pump.rs`, `join_turn.rs`) — vùng việc đang dở của bạn cho milestone M6, không
phải phần kế hoạch này. Sửa vào đó là đè lên WIP không thuộc phạm vi tôi được giao,
và 6 test đỏ kia là **cổng bảa vệ** cho WIP đó, không phải cho P0–P4. Tôi ghi lại
đây và để nguyên trạng.

Với `e2e_06` thì ngược lại: nó **không** phải WIP của bạn. Nhưng tôi cũng **không
tự sửa**, và lý do bây giờ đã khác hẳn so với lúc đầu: không phải vì kịch bản dùng
chung, mà vì **sửa nó đúng cách đòi một quyết định về chính sách sandbox** mà
không phải việc tôi nên tự quyết. Cách sửa tối thiểu và trung thực nhất không cần
đụng chính sách: cho `e2e_06` **phát biểu trước** rằng nó đã spawn được tiến trình
(`assert!(tool_calls >= 2)` trước khi kiểm tra outcome), để nó **đỏ đúng lý do**
trên host thiếu sandbox thay vì đỏ với thông báo sai. Nhưng ngay cả vậy, kịch bản
vẫn cần một tiến trình chạy lâu *không* phụ thuộc GUI, và đó là quyết định về
`scripted_scenarios.rs`. Tôi để nguyên trạng và ghi ở đây.

---

### T.17 Bốn lỗi trong harness khiến "key bị thu hồi" — và nó **không** phải key

Mục T.14 và các mục sau nó đều viết một câu giống nhau: *"bị key benchmark đã bị
thu hồi chặn"*. Câu đó **sai**, và sai theo cách tốn kém nhất: nó biến một lỗi cấu
hình thành một sự thật về provider. Mục này ghi lại chuỗi sự kiện thật, và ở cuối
nói rõ **tôi đã sửa gì và không sửa gì**.

#### 17.1 Key không chết. Ba tên credential đang cùng lưu hành

Probe ngày 2026-09-30, in `present` / `length` / HTTP status, **không** in giá trị
(`benchmark_runs/harness/probe_both_keys.py`, `probe_kira_file.py`):

| nguồn | trạng thái |
|---|---|
| env `KIRAAI_API_KEY` (37 ký tự) | **SỐNG** — HTTP 200, `mimo-v2.6-flash` |
| env `KIRA_API_KEY` | unset |
| `%TEMP%\opencode\kira.key` | không tồn tại |
| `~/.windagent/model_gateway.key` (44 byte) | **CHẾT** — 401 `invalid_token` |

Chỉ có **một** key bị thu hồi: key *file*. Nó không phải key mà launcher dùng —
launcher chọn key *file* **vì** env unset. Chuỗi nhân quả đúng là:

1. `run_bench.ps1:32` đặt mặc định `[string]$CredentialEnv = 'KIRA_API_KEY'`.
2. Tên đó **unset**, nên `:84` rơi vào nhánh fallback.
3. `:85` lấy phần tử đầu tiên tồn tại trong danh sách ứng viên (`:80-83`) — đó là
   `~/.windagent/model_gateway.key`, 44 byte.
4. `:89` nạp nó vào `KIRA_API_KEY`, in `credential ... loaded from ...` — trông
   y hệt một lần cấu hình thành công.
5. Mọi trial chết 401.

Tên env thật sự sống là `KIRAAI_API_KEY`, và
`benchmark_runs/reports/PHASE_AC_LIVE_BENCH_20260926.md:99` đã ghi từ 2026-09-26:
key file 401 còn `KIRAAI_API_KEY` mới là key dùng được. Tức là bằng chứng nằm sẵn
trong repo từ bốn ngày trước; tôi chỉ không mở đúng tờ báo cáo đó.

**LỖI NÀY ĐÃ SỬA, và quyết định cũ ở đây là sai.** Bản nháp trước viết: để
nguyên `run_bench.ps1:32` là `KIRA_API_KEY`, với lý do rằng dòng
`[bench] credential ... loaded from <file>` chính là dấu hiệu đã cứu cả phiên
này, nên giữ một mặc định hỏng là giữ lưới an toàn.

Lập luận đó sai ở chỗ nó đánh đổi sai hai thứ. Nó giữ được *tín hiệu*, nhưng đổi
bằng việc **lần chạy đúng mặc định trở thành lần chạy sai** — và đó là cái giá
mà mọi người sau này phải trả, kể cả người không biết chuyện key file là gì.
Mặt khác, tín hiệu không cần mặc định hỏng để tồn tại: nó nằm ở *nhánh fallback*,
chạy bất kể mặc định là gì.

Nên sửa cả hai phía:

- `run_bench.ps1:32` → `KIRAAI_API_KEY`. Lần chạy đúng giờ giờ đúng **ngay cả khi
  người vận hành không biết tới chuyện này**.
- Nhánh đọc key file giờ có `Write-Warning` nói thẳng file đã đo 401 còn env đo
  200, kèm hướng export. Tín hiệu cũ được nâng lên thành cảnh báo thay vì bị
  xoá.

Cái thứ hai là phần quan trọng. Nếu chỉ sửa dòng 32 thì đúng là đã mất dấu hiệu,
và plan này sẽ ghi đúng như nó nói.

#### 17.2 Hai lỗi trả exit 0, và một lỗi thứ ba trả exit 0 luôn nhưng đo **sai đối tượng**

Sửa xong credential vẫn **chưa** có một số đo. Hai lỗi nữa phải mở ra trước:

**Lỗi A — `$JobsDir` không được tạo.** `run_bench.ps1:139-140` tính `$outLog`
bên trong `$JobsDir` rồi đưa thẳng vào `Start-Process -RedirectStandardOutput`
(`:180-182`) **mà không `New-Item`**. Đã kiểm chứng 2026-09-30: `Start-Process` với
redirect trỏ vào thư mục chưa tồn tại **không ném lỗi** — nó trả về process object
có `ExitCode = null`, không ghi log, không tạo job dir, và `$ErrorActionPreference =
'Stop'` (`:37`) không bắt được. Đã sửa: `New-Item -ItemType Directory -Force` tại
`:111`.

Lỗi này chưa bao giờ lộ ra vì **mọi job lịch sử đều truyền một `JobsDir` đã tồn
tại sẵn**. Nó là lỗi im lặng của loại nguy hiểm nhất: trông như đã cấu hình xong.

**LỖI B — `$process.ExitCode` không bao giờ được materialize.** Dòng cũ là
`$process.WaitForExit()` rồi `exit $process.ExitCode`. Trên host này, không chạm
`.Handle` thì `ExitCode` vẫn là `$null` sau `WaitForExit()`, nên `exit $null` ra 0.
Quan sát được `harbor exit=` **rỗng** trên *cả* lần chạy hỏng *lẫn* lần chạy được.
Đã sửa: cache handle (`:189`), đọc một lần vào `$harborExit` (`:191`), in ra
(`:192`), và chặn null ở cuối file (`:215-216`).

> **Caveat bắt buộc về Lỗi B: n = 1, và nó không ổn định.** Probe lặp lại ba lần:
> lần đầu trả `null`, ba lần sau trả `7`, rồi 12/12 lần sau trả `7`. Tức là handle
> cache *đã* giữ được exit code trên các lần chạy thật — campaign 12 task in ra
> `harbor exit=0` rõ ràng — nhưng tôi chỉ có **một** lần chạy trên một job thật
> để dựng lên kết luận này. Đây là sửa đúng hướng và có bằng chứng hỗ trợ, **không
> phải** sửa đã được chứng minh ổn định.

**Một điều đã giải thích được (2026-09-30), và nó không phải lỗi của script.** Log
campaign 12 task in `[bench] canary schedule verification FAILED` (dòng `:202`) rồi
script `exit 3` (`:204`), nhưng wrapper báo `[exited with code 0]`. Tôi đã chạy lại
đúng khối đó bằng tay và `OUTER_EXIT=3`: `verify_canary.py` trả 1, `$LASTEXITCODE`
bắt được, `exit 3` truyền ra đúng. `run_bench.ps1` **không sai** ở đường này.

Exit code bị nuốt là do **chính tôi gọi sai**. Tôi chạy
`powershell -File run_bench.ps1 ... 2>&1 | tail -40`, và trong bash exit status của
một pipeline là exit status của **lệnh cuối cùng** — `tail` trả 0. Cùng cái lỗi đó tái
diễn y hệt ở canary free-model ngay sau đó: script in `FAILED` và ghi
`final_exit = 3` vào `status.json`, còn wrapper vẫn in `[exited with code 0]` — vì tôi
lại pipe qua `tail`.

Hệ quả cho Lỗi B: nó **vẫn là lỗi thật** (`ExitCode` null trên job thật, đã đo), nhưng
nó **không** phải nguyên nhân của chênh lệch 3-vs-0 này. Hai thứ từng bị nhập làm một.

Vì vậy thay vì sửa thêm vào một file không hỏng, tôi ghi verdict xuống đĩa: `status.json`
(`:152-169`) nhận `schedule_verified` / `schedule_exit` / `final_exit`, và mọi nhánh
thoát đều ghi (`:203`, `:207`, `:211`). Canary free-model đã chứng minh cơ chế này chạy
đúng ngay lần đầu: `final_exit = 3` nằm trong file trong khi wrapper vẫn báo 0.

**LỖI C — benchmark không chạy source của bạn, nó chạy một binary đóng băng.** Agent
chạy trong container Linux, và adapter upload sẵn một binary musl đã build:
`DEFAULT_BINARY` (`wind_agent.py:118`), dùng ở `_binary()` (`:542-551`), nằm ở
`benchmark_runs/harness/wind-linux-x86_64-musl/wind`. Nên thêm một `ModelRecord` vào
`static_catalog.rs` **không có tác dụng gì** cho tới khi binary đó được build lại —
`cargo build -p wind-model` trên máy host không liên quan, vì crate đó chưa bao giờ
nằm trong container.

Đã kiểm chứng 2026-09-30, và nó đúng cái bẫy đã ghi ở
[correction-log.md](../audit/correction-log.md) lần 6 (bản vá có, artifact copy nhầm
đường): thêm record xong, build host xanh, 205 test `wind-model` xanh — rồi canary 2
task `free-check-2` chết **cả hai** trial với `NonZeroAgentExitCodeError`, agent exit
`70`. Lý do nằm ngay trong stdout của chính trial:
`CAPABILITY_UNSUPPORTED: model "mimo-v2.6-flash-free" is not in the catalog`. Mốc thời
gian phân định: binary `2026-09-28 01:14`, catalog sửa lúc `2026-09-30 13:42` — binary
cũ hơn 2,5 ngày.

Đây là lỗi im lặng **khác** Lỗi A và B: run khởi động thật, có exit code thật, có trial
thật, và vẫn đo sai đối tượng. Không có tín hiệu nào báo động. Cách chặn: **mọi lần
chạy phụ thuộc thay đổi source phải build lại musl trước**, và ghi mtime/sha của binary
vào hồ sơ run.

Một hệ quả phải nói thẳng: binary được build từ **working tree**, mà working tree đang
bẩn (P2.1c, delegation WIP…). Nghĩa là run free-model **khác** `mimo12-r1-20260930` ở
**cả hai** chiều — model *và* binary. Nên phép so paid-vs-free lần này **bị nhiễu**,
không đọc được như một A/B sạch của model. Nếu cần A/B sạch thì phải build lại **cả
hai** nhánh từ cùng một cây.

#### 17.3 Cổng OpenRouter **đã đóng**, không phải "còn mở"

Tôi đã khẳng định trong phiên này rằng có thể chạy qua OpenRouter vì adapter có
template. **Sai, và tôi rút lại ngay khi tự kiểm.** Số đếm là tổng (không phải mẫu):

- `static_catalog.rs` có **13** bản ghi `provider_id: "openrouter"`, tất cả trong
  một file.
- `xiaomi` xuất hiện **0** lần trong toàn bộ catalog.
- Bản ghi duy nhất cho mimo là `kira/mimo-v2.6-flash` (`:302-323`), với
  `provider_id: "kira"`, `provider_model_id: "mimo-v2.6-flash"`,
  `cost_class: ModelCostClass::Paid` (`:318`).

Và `gateway.rs:216-219` resolve model ở **bước 2/3**, trước capability gate và trước
mọi lệnh gọi mạng. Một lần chạy OpenRouter sẽ chết `InvalidRequest` **trước khi
gửi packet nào**. Không có traffic nào để thu được, nên đừng mất thêm giờ vào nó.

#### 17.4 Canary 2 task — số đầu tiên thật sự đo được

Chạy `cred-check-2` (2 task, `mimo-v2.6-flash`, `-CredentialEnv KIRAAI_API_KEY`):
`verify_canary.py` trả `PASS` — requested 2 / scheduled 2 / started 2 / finished 2,
0 errored. Log: `benchmark_runs/terminal_bench_2_1/cred_check/cred-check-2.out.log`.

Đọc read-only trên hai trial DB
(`cred_check/cred-check-2/*/agent/wind-state/wind.db`), cột
`model_requests.first_token_at`:

| chỉ số | giá trị |
|---|---|
| `ttft_coverage` | **0,966** (57/59 request có giá trị) — vượt ngưỡng `> 0,90` |
| TTFT p50 | 6,9 s |
| TTFT **p95** | 78,0 s — **nearest-rank, n = 57** |
| TTFT max | 216,9 s |
| vượt ngưỡng 300 s | **0** request |
| 2 request NULL | đều `state = FAILED`, `error_kind = TIMEOUT` |

> **Phương pháp quantile là mang ý nghĩa, phải ghi kèm.** p95 = 78,0 s là
> **nearest-rank** trên 57 giá trị. Nội suy tuyến tính trên **cùng 57 giá trị đó**
> cho một con số khác (kiểm đối chiếu độc lập báo 72,6 s — con số này tôi **không tự
> tính lại**, nêu ở đây để có người kiểm). Với n = 57, p90/p95 bị **6 giá trị đầu
> ấn định**, và đuôi là **một** dòng ở 216,9 s — đừng đọc p95 như một mô tả ổn định
> của phân phối.

Về `0,097` trong `benchmark_runs/gates.json` (cổng `ttft_coverage`, `met: false`):
**không so được, và không phải hồi quy.** Caveat của chính file ghi rõ *"corpus chạy
TRƯỚC khi có người ghi cột"*. Corpus không thấy được cột nên không thấy được giá trị.
Số 0,097 đo là *"tỉ lệ quan sát được"*, con số 0,966 đo là *"tỉ lệ có giá trị trong
số quan sát được"*. Hai tỉ lệ khác mẫu số.

#### 17.5 Campaign 12 task — đã xong

`mimo12-r1-20260930` (12 task, `mimo-v2.6-flash`, concurrent 4) kết thúc
`finished_at: 2026-09-30T12:32:04`. `verify_canary.py` trả **FAIL**: 12 started /
10 finished / 2 errored.

- **Giải 2/12** (`mean = 0,1667`): `torch-tensor-parallelism`, `regex-log`.
- Lỗi 2 trial: `merge-diff-arc-agi-task` (`AgentTimeoutError`),
  `torch-pipeline-parallelism` (`VerifierTimeoutError`).
- 9 trial còn lại reward 0,0.

Con số này **chưa** dùng để kết luận gì về năng lực agent. Một lần chạy, một
model, 12 task, còn 2 trial chết vì timeout — đó là một **điểm dữ liệu**, không phải
baseline. Nó đủ để chứng minh **pipeline đo được** (P0.2 có số, `lost_work_turns`
đo được trên traffic thật), không đủ để so sánh.

#### 17.6 Model free: ba lớp phải sửa, và hai model free có **hai** trần khác nhau

Hai model người dùng nêu **tồn tại thật** ở provider. `probe_kira_models.py` gọi
`kiraai.vn/api/v1/models`: cả `mimo-v2.6-flash-free` và `qwen3.8-flash-next-free` báo
`is_free = true`, `context 1_000_000`, `max_output 128_000`; còn `mimo-v2.6-flash` báo
`is_free = false`. Đó là cơ sở cho `ModelCostClass::Free` theo đúng P36 — **không** suy
từ hậu tố `-free`. TOOLS cũng được kiểm bằng request sống: `finish_reason = tool_calls`
với tên `read_file` và arguments parse ra `path`, cộng một request streaming có event
nội dung đầu tiên (24,6 s với mimo-free, 3,1 s với qwen-free).

Ba lớp phải sửa, và **tầng ba không ai ngờ tới**:

1. **Catalog là whitelist.** `gateway.rs:216-219` resolve model ở bước 2/3, trước
   capability gate (`:222-223`) và trước mọi lệnh gọi mạng; `unknown_model_policy =
   "deny"`. Tên lạ chết `InvalidRequest` mà chưa gửi packet nào.
2. **Phải build lại binary musl.** Thêm record vào source là vô hiệu với container —
   xem Lỗi C ở §17.2.
3. **HEAD không build được cho Linux.** Commit `37500aa` (2026-09-29) thêm
   `wind-capture/src/wgc/**` (~3.300 dòng) cùng `windows-capture`/`wasapi` mà
   `lib.rs:26` khai `pub mod wgc;` **không** gate `cfg(windows)`, trong khi
   `wind-runtime` phụ thuộc `wind-capture` vô điều kiện. Cross-compile musl chết 7 lỗi
   `use of unresolved module or unlinked crate`. Điều này trái với chính
   `wind-capture/Cargo.toml:35` ("the rest of `wind-capture` still builds anywhere").

**Phát hiện nặng hơn: binary 09-28 không tái lập được từ commit nào.** Ở `7164cf4`,
`mark_streaming` **được định nghĩa** (`persistence/model/request.rs:186`) nhưng **không
có caller**. Chính repo tự nói thế, bằng hai nơi: comment của hàm thay thế tại
`request.rs:193-194` (*"This replaces `mark_streaming`, which wrote
`state = 'STREAMING'` and had no caller"*) và test
`agent/wind-agent/tests/request_liveness.rs:979`. Ở HEAD nó đã bị thay bằng
`record_first_token` (`:200-212`). Mà `37500aa` vừa mang cơ chế mới vừa mang code
Windows, còn `37500aa~1` chính là `7164cf4` — **không có commit nào ở giữa**. Nên: số
liệu P0.2 (`ttft_coverage = 0,966`) lấy từ một binary build từ **working tree chưa
commit**, và từ HEAD trở đi không tồn tại commit nào cho ra binary musl có cột
`first_token_at` chạy được. Một preflight doc
(`rc_329cbd1/preflight/P34_3_PREFLIGHT.md:15`) ghi "built from 329cbd1" cũng sai: `329cbd1`
không có `mimo-v2.6-flash` trong catalog, không thể là binary chạy được ngày 09-28.

**Đo được gì trên model free.** `free-check-2b` (2 task, `mimo-v2.6-flash-free`): model
**resolve thành công**, agent làm việc thật — 12 model call, 5 tool call, 607 s — rồi
chết vì chuỗi 504. Đọc `model_requests` trên hai trial DB:

| | `cred-check-2` (bin 09-28) | `paidctrl-check-2` (bin mới) | `free-check-2b` (bin mới) |
|---|---|---|---|
| model | paid | **paid** | free |
| request | 59 | 60 | 28 |
| COMPLETED | 57 | 50 | **13** |
| `ttft_coverage` | **0,966** | **0,000** | **0,000** |
| duration p50 (COMPLETED) | 7,3 s | 19,0 s | 40,2 s |
| duration p50 (FAILED) | 153,6 s | 60,2 s | 60,2 s |

Cột FAILED của run free **không đẹp bằng một phân phối — nó là một vách**: 15/15 lỗi
đều `PROVIDER_TIMEOUT` / `provider returned HTTP 504` trong khoảng **60,1–60,3 s**, và
mọi request COMPLETED đều **≤ 59,5 s**. Tầng trả phí thì có bản 217 s (run binary
09-28). Đây là **trần phía provider**, không phải lỗi router.

> **Đính chính (2026-09-30, sau khi chạy qwen): trần 60 s là của `mimo-v2.6-flash-free`,
> không phải của "tầng free".** Bản đầu của mục này đã đo trên mimo-free rồi kết luận
> như thể đó là thuộc tính chung. Campaign `qwenfree12-r1-20260930` đo ngược lại — chi
> tiết ở §17.7.

Và phép so sánh phải nói thẳng chỗ nó bị nhiễu: `ttft_coverage = 0,000` xuất hiện ở
**cả hai** model trên binary mới, kể cả model trả phí — nên nó là thuộc tính của binary
đã build lại, **không** phải của model free. Cùng lý do, 6 lần 504@60 s trong
`paidctrl` không xuất hiện ở run binary 09-28. Tức bản build lại từ `7164cf4` **tệ
hơn** binary mà baseline `mimo12-r1-20260930` đã dùng, vì mất cơ chế ghi
`first_token_at`. Số 0,000 ở đây là **cột chết**, đừng đọc như "model free không có
token đầu".

**Sửa build musl: hai file, và nó không thể làm mất gì.** `wind-capture` chuyển thành
`[target.'cfg(windows)'.dependencies]` của `wind-runtime`, và `mod course` gate theo
`cfg(windows)`. Lập luận an toàn làm nền: trên Linux **crate này trước đây không build
được**, nên không tồn tại chức năng nào trên Linux để mất; còn trên Windows `cfg` là
true nên hành vi **không đổi một dòng**. Đây là thay đổi chỉ mở khoá. Nó cũng đúng
ngữ nghĩa: `course` là đường duy nhất chạm `wind-capture`, mà `wind-capture` gọi
`windows_capture`/`wasapi` vô điều kiện — quay hình là việc của Windows.

Lập luận "không đổi một dòng trên Windows" có bằng chứng compile đi kèm:
`cargo check -p wind-runtime --locked --all-targets --features system-gates` trong
worktree đó **xanh 38,05 s**, và `wind-capture` / `wasapi` / `windows-capture` vẫn nằm
trong danh sách crate được build — tức target-gate không cắt mất gì trên Windows, và
cả 30 `[[test]]` mang `system-gates` vẫn biên dịch được. Đây là bằng chứng **biên
dịch**, không phải bằng chứng hành vi: tôi chưa chạy test suite trên worktree, vì
`agent/wind-agent/tests/request_liveness.rs` và `delegation_join_production.rs` đang
là WIP của người dùng và đỏ sẵn trong cây chính.

Sau khi sửa, cross-compile musl từ HEAD thành công (`Finished release` 2m46s, artifact
21.692.024 byte, `strings` xác nhận có `mimo-v2.6-flash-free` **trước khi** copy — kiểm
đúng đường artifact `x86_64-unknown-linux-musl/release/`, đúng bài học correction-log
lần 6). Chạy lại canary đối chứng với model **trả phí trên binary này** cho
`ttft_coverage = 0,846` (26 request, 22 có giá trị) — chứng minh bằng chứng rằng
`0,000` trước đó thuộc về binary đã build lại, không thuộc về model.

**Phép so sánh sạch: cùng một binary, hai model.**

| | PAID `mimo-v2.6-flash` | FREE `mimo-v2.6-flash-free` |
|---|---|---|
| `ttft_coverage` | **0,846** | **0,667** |
| request | 26 | 21 |
| COMPLETED | 22 | 13 |
| duration p50 (COMPLETED) | **6,7 s** | **30,4 s** |
| duration p95 (COMPLETED) | 46,0 s | 55,3 s |
| duration max (COMPLETED) | **77,3 s** | **55,3 s** |
| FAILED | 4 | 8 |

`mimo-v2.6-flash-free` chậm hơn ~4,5 lần ở p50, và **trần thực tế của nó nằm dưới
60 s**: request free hoàn tất được không cái nào vượt 55,3 s, trong khi bên trả phí có
bản 77,3 s (và 216,9 s ở run binary 09-28). Phép đo này quy được cho **mimo-free**,
đo trên một binary duy nhất — nhưng **không** quy cho cả tầng free, và mục §17.7 ghi
lại bằng chứng ngược lại.

Vì probe dòng đầu báo `qwen3.8-flash-next-free` có token đầu **3,1 s** so với
mimo-free **24,6 s**, campaign 12 task chạy trên **qwen** chứ không phải mimo — cùng lý
do: đo một model mà tầng free còn gánh nổi, thay vì đo một model đã biết là quá chậm.

#### 17.7 Campaign qwen free: **hai trần khác nhau**, và một rate limit mà chính campaign tự đụng vào

`qwenfree12-r1-20260930` (12 task, `qwen3.8-flash-next-free`, concurrent 4) **đã xong**
lúc `15:40:46`, sau 20 phút. Launcher `exit 3`; `status.json` ghi
`harbor_exit: 0, schedule_verified: false, schedule_exit: 1, final_exit: 3`.

`exit 3` **là phán quyết đúng, không phải lỗi**: `verify_canary.py` báo
`requested 12 / scheduled 12 / started 12 / finished 10, errored 2` — hai trial
`torch-tensor-parallelism` và `torch-pipeline-parallelism` chết vì `VerifierTimeoutError`.
Không có trial nào pending, running hay missing. Đây là lần đầu `status.json` được dùng
đúng mục đích, và nó trả lời trong một dòng cái mà trước đó chỉ nằm rải rác trong
`result.json` với exit code bị nuốt.

**Kết quả: 0/12 giải, `mean reward = 0,0`** — so với baseline trả phí 2/12 (`0,1667`).
Hai task baseline giải được (`regex-log`, `torch-tensor-parallelism`) thì run free
**không giải được cái nào**.

> Số 0 này là 0 thật, không phải 0 rỗng: 20 trial có request `COMPLETED` và output
> token rồi vẫn ăn 0. Tách chi tiết 2 trial rỗng, mẫu số 10-vs-12 của `r1`, và
> phép so sánh cùng `dataset ref` với `mimo` — ở §13.7.

**qwen-free không có vách 60 s.** Vách đó là của mimo-free. Ở qwen, lỗi chia làm ba
nhóm, và **không nhóm nào nằm quanh 60 s**:

| nhóm | `error_code` | thông điệp | thời lượng |
|---|---|---|---|
| treo tới hạn | `PROVIDER_TIMEOUT` | `model request timeout expired: overall deadline` | **160,7 – 301,0 s** |
| bị chặn rate | `PROVIDER_RATE_LIMITED` | *"Bạn đã đạt giới hạn cuộc gọi tối đa (7 yêu cầu/phút). Vui lòng đợi 41 giây nữa."* | **0,0 – 0,1 s** |
| hết route | `PROVIDER_INTERNAL` | `provider routes exhausted: every compatible route failed or is cooling down` | **0,0 – 0,1 s** |

Phân phối **hai đỉnh**: một đỉnh tức thì (bị từ chối trước khi còn kịp làm gì), một đỉnh
rất xa (một request treo 5 phút rồi bị hạn chót riêng của turn cắt). Không cái nào ở
60 s. Nghĩa là **"trần 60 s" ở §17.6 là đặc tính của `mimo-v2.6-flash-free`, không
phải của tầng free** — đã đính chính ngay tại đó.

Ngược lại, **khi nó chạy thì qwen-free nhanh**. Gộp 4 trial đầu: `COMPLETED` p50 =
**8,0 s** — nhanh ngang model trả phí (6,7 s), và nhanh hơn hẳn mimo-free (30,4 s). Ba
trial trong bốn có p50 dưới 9,5 s. Vậy "tầng free chậm" cũng là kết luận quá rộng:
**chậm là mimo-free, nhanh là qwen-free**.

Hai trong ba nhóm lỗi trên **không phải lỗi router**, và phân biệt là điều quan trọng:
`provider routes exhausted` là thông điệp **của chính WindAgent**
(`services/router/wind-model/src/application/dispatch.rs:461`) — nó nghĩa là chuỗi
fallback của router không còn upstream nào khoẻ. Chuỗi đó là: provider trả 429 →
`health.rs:441` đánh dấu *"provider scope rate limited; cooling down"* →
`dispatch.rs:169` bỏ qua route (*"route skipped: provider scope is cooling down"*) →
hết route thì `dispatch.rs:461` mới nói "exhausted". Tức nó **tổng hợp** 429 từ upstream
chứ không phải upstream trả về câu đó. Còn `overall deadline` là hạn chót của agent, không
phải của provider. Trái với `HTTP 504 @ 60 s` của mimo-free, là lỗi thật phía provider.

**Và campaign này tự đụng vào rate limit của chính nó — giờ đã đo được.** Provider nói rõ
**7 yêu cầu/phút**. Dựng lại mốc `dispatched_at` của cả 12 trial: **cửa sổ 60 s đầu tiên
đã có 15 lần dispatch** (4 slot mở cùng lúc ngay giây `08:20:58`), và **35/67 thời điểm
dispatch rơi vào một cửa sổ đang vượt trần**. Tổng cộng **40/67 request hỏng = 0,597**.

Nên con số **0/12 không tách được** "qwen-free yếu" khỏi "campaign tự throttle chính nó".
Đây là **lỗi thiết kế phép đo**, cùng loại với Lỗi A/B/C ở §17.2: harness đặt ra một
con số rồi đọc nó thành phẩm chất của đối tượng đang đo. Run baseline trả phí cùng
`-Concurrent 4` có tốc độ trung bình 3,1 req/min trên 3.945 s — thấp hơn, nhưng nó
**không có trần**. Muốn đo qwen-free cho ra ý nghĩa thì phải hạ `Concurrent` xuống 1–2
và chạy lại, hoặc chấp nhận nó là phép đo "WindAgent dưới tải vượt trần".

**Lần chạy sạch đã được khởi động** (`qwenfree12-c1-20260930`, 12 task, `Concurrent 1`,
cùng danh sách task, cùng model) để lấy con số tách được. Chưa có kết quả — mục này
sẽ cập nhật khi nó xong.

**Còn một phát hiện về chính cổng `ttft_coverage`, và nó không thuộc về model nào.**

Định nghĩa thật nằm ở `benchmark_runs/harness/measure_gates.py:186`:

```python
"value": (stamped_requests / dispatched_requests) if dispatched_requests else 0.0
```

tức mẫu số là **`dispatched_at IS NOT NULL`** (`:117-120`), tức **mọi** request đã đi ra,
kể cả cái đã hỏng. Tôi từng đo bằng mẫu số "đã kết thúc" — chạy lại bằng đúng công thức
của cổng thì các con số cũ **tái lập đúng y như cũ** (`headpaid` 22/26 = 0,846; `headfree`
14/21 = 0,667; `cred-check-2` 57/59 = 0,966), nên phép so sánh ở §17.6 vẫn hợp lệ. Và
`never_dispatched = 0` ở **mọi** run — bộ lọc `dispatched` thực tế là vô nghĩa, mẫu số
chính là tổng số dòng.

Nhưng cột kiểm chứng mới lộ ra điều đáng nói: **mọi request `COMPLETED` đều có
`first_token_at`, trên mọi binary còn sống.**

| run | `stamped/COMPLETED` | `stamped/dispatched` (giá trị cổng) |
|---|---|---|
| `cred-check-2` | **57/57 = 1,000** | 0,966 |
| `headpaid-check-2` | **22/22 = 1,000** | 0,846 |
| `headfree-check-2` | **13/13 = 1,000** | 0,667 |
| `qwenfree12-r1` (12 trial) | **27/27 = 1,000** | 0,403 |
| `paidctrl-check-2` | 0/50 = 0,000 | 0,000 |
| `free-check-2b` | 0/13 = 0,000 | 0,000 |

Nghĩa là **toàn bộ** phần dưới 1,0 là những request **chết**, chứ không phải request
được ghi thiếu. Cột `first_token_at` không hề hỏng trên bất kỳ binary nào có wiring.

Hệ quả: cổng hiện tại **trộn hai câu hỏi khác nhau** — "cột ghi được không" (mục đích
của P0.2) và "request có thành công không" (thuộc tính provider). Nó vẫn bắt được cột
chết — hai run `0,000` ở dưới là bằng chứng — nhưng nó **gộp thêm** tỉ lệ thất bại của
provider vào một cổng về instrumentation. Với mẫu số `COMPLETED`, cột chết vẫn là
`0,000` còn câu hỏi instrumentation tách ra được khỏi câu hỏi độ tin cậy.

Con số đáng chú ý nhất ở đây: **campaign baseline `mimo12-r1-20260930` ra 182/205 =
0,888 — dưới ngưỡng `> 0,90`**, trong khi canary 2 task ra 0,966. Cùng một cổng, hai
kết quả trái chiều, và lý do là toàn bộ 23 request hụt đều là request chết.

**Quyết định (2026-09-30, đã thi hành — commit `688ff93`): đổi mẫu số sang
`COMPLETED`.** Người dùng đã giao quyền hoàn thiện kế hoạch mà không hỏi, nên đây là
quyết định của tôi và tôi ghi rõ để có thể bác bỏ: cổng trả lời "cột
`first_token_at` có được ghi không", và một request chưa hoàn tất thì không có token
đầu để ghi. Giá trị cũ **không bị xóa** — nó nằm ở `value_under_old_denominator`, để
tỉ lệ request chết không biến mất khỏi báo cáo.

Trong lúc sửa, tôi phát hiện thêm một lỗi cùng loại, tệ hơn nhiều: **`"met"` bị
hardcode `False`** (`:189`) — không phải "chưa đạt" mà là **không bao giờ đạt**, bất
kể dữ liệu ra sao. Nay nó được tính thật.

**Và con số gộp 19,0% là con số vô nghĩa — bảng theo run mới là bằng chứng.** Chia
`benchmark_runs/` ra 54 run, phân loại bằng tiêu chí quyết được từ dữ liệu ("run có
dòng `first_token_at` nào không"):

| nhóm | số run | coverage |
|---|---|---|
| **chưa nối cột** (`stamped = 0`) | **37** | đều **0,0%** |
| **đã nối cột** (`stamped > 0`) | **17** | **17/17 đạt**, kém nhất **93,3%** |

**Không run nào rơi vào khoảng giữa** — không 50%, không 80%. Phân bố bimodal tuyệt đối
đó là chữ ký của một *ranh giới binary*, không phải của một cột hay ghi: nếu cột hỏng
tùy lúc thì sẽ rải rác các giá trị trung gian.

Kiểm chứng độc lập, không vòng qua chính tiêu chí phân loại: trong `paidctrl-check-2`
và `free-check-2b` tôi **đã dựng có chủ đích** từ worktree `7164cf4` làm nhóm đối
chứng. Hai run đó đúng là hai run 0% duy nhất còn lại trong ngày 30. Quy toàn bộ 66
request `COMPLETED` thiếu token của ngày 2026-09-30:

```text
  paidctrl-check-2    50    0     -> binary 7164cf4 (đối chứng, cố ý)
  free-check-2b       13    0     -> binary 7164cf4 (đối chứng, cố ý)
  mimo12-r1            3    3     -> binary HEAD
  ------------------------------------
  TỔNG               377  311     pooled 82,5%,  còn thiếu 66 = 50 + 13 + 3
```

**Không còn số nào lạc.** Sau khi loại 63 request của binary chưa nối, coverage ngày
30 là **311/314 = 99,0%**.

**Ba request còn lại không phải lỗi — chúng là thiết kế đúng đang chạy.** Cả ba có
`finish_reason = 'stop'`, `output_tokens = 18023` (giống hệt nhau — một trần cứng),
`text` rỗng, `tool_calls = 0`, và 48.583–55.037 ký tự `reasoning`. Toàn bộ ngân sách
output đi vào suy luận, model bị cắt ở trần trước khi kịp phát ra một delta nào đủ
"nhìn thấy được".

Điều này truy được tới mã nguồn, không phải suy đoán: `model_step.rs:311-319` chỉ đóng
dấu cho `TextDelta` và `ToolCallStarted`/`ToolCallArgumentsDelta`; `_ => {}` nuốt
reasoning. Và `model_step.rs:282-286` nói rõ đó là **cố ý**: *"Visible is text and tool
traffic only… recording them would only rebuild the same ambiguity under a different
name."*

Cần phân biệt mạnh: dòng đối chứng `mreq_1790742068_bba_0` có **46.810 ký tự
reasoning** và vẫn **có** `first_token_at`. Nên khác biệt **không** phải khối lượng
reasoning, mà là có phát ra delta nhìn thấy được hay không.

**Kết luận P0.2: cổng đạt, và đạt trên mọi run đã nối cột.** Nhưng nó chỉ đạt *vì
cột được ghi đúng*, chứ không phải vì mọi request đều sinh ra token nhìn thấy được —
và ba dòng kia cho thấy `first_token_at IS NULL` nay **đã giải mã được** thành một
nghĩa mới: *"model có sinh ra thứ gì đó, nhưng không phải thứ người dùng thấy"*.
Đó là một chế độ hỏng mà runtime hiện chưa có tên, và nó xuất hiện đúng ở các request
chậm nhất — những cái mà TTFT vốn dễ bỏ sót nhất. Ghi lại như **quan sát**, không
phải khiếm khuyết đã sửa.


#### 17.8 P2.2 — khe thật thu hẹp, và nhãn bằng chứng phải theo kèm

Đây là phần tôi **suy luận, không đo** — ghi rõ để không ai đọc như kết quả chạy.
Bằng chứng quyết định nằm trong chính file probe:
`apps/cli/tests/p2_2_effect_dedup_probe.rs:28-31` tự ghi *"**NOT RUN.** This file
was written without executing it... every assertion below is a prediction derived
from the call chain"*.

> **[Cập nhật 2026-09-30: file đã CHẠY lần đầu, 2/2 xanh.]** Dòng "NOT RUN" ở
> trên **giờ sai** — nó mô tả trạng thái trước khi chạy. Lưu ý bên dưới vẫn đúng về
> mặt phương pháp: đây là **bằng chứng đầu tiên**, không phải kết luận đã đo đạc
> đầy đủ. Nhưng nó **có bằng chứng dương**, nên không rỗng:
>
> | mắt xích | kết quả chạy |
> |---|---|
> | `chat_never_dispatches_a_tool_call` | **xanh** — abort ở `after_tool_effect` không nổ trên `chat`, đúng như dự đoán |
> | `reentry_after_effect_crash_does_not_dispatch_twice` | **xanh** — và đây mới là phép đo thật |
>
> Phép đo thật diễn ra thế này: run 1 abort **giữa lúc effect đã xảy ra và lúc
> receipt được ghi** (`stderr` chứa `after_tool_effect`, file đã bị ghi đúng một
> lần — `tool_operations` = 1, `COUNT(DISTINCT tool_call_id)` = 1,
> `model_tool_calls` = 1, `tool_results` = **0**). Người dùng sửa lại file đó. Run 2
> gửi **đúng request cũ, đúng idempotency key cũ**. Kết quả: các đếm không đổi, và
> nội dung file vẫn là bản sửa của người dùng.
>
> **Điều này không lật kết luận P2.2 — nó làm kết luận sắc hơn.** Cơ chế đang có
> **từ chối ở cấp turn**, không phải dedup ở cấp tool call: run 2 fail đúng như
> mong đợi (*"re-entry onto a finalized turn is expected to fail closed"*). Nghĩa
> là turn vừa chết sau effect **không resume được nữa**, thay vì resume và bỏ qua
> cái đã xong. Đó đúng là hình dạng T.14 mô tả, giờ **có số** thay vì suy luận.
> Cái còn thiếu vẫn nguyên vẹn: cột dấu vết effect trên hàng `request` và bộ chặn
> mức tool call.

> **Phép đo còn thêm một vế, và vế này quyết định cách dựng (2026-09-30).**
> Probe bây giờ đọc cả trạng thái mà dòng `tool_operations` còn lại sau khi crash.
> Kết quả:
>
> ```
> P2.2 effect-trace probe: at crash, tool_operations.state = "DISPATCHING",
>                                      side_effect_class = "WORKSPACE_MUTATION"
> ```
>
> Trong khi `approved.txt` trên đĩa **đã chứa nội dung được ghi**. Tức là sổ
> **không** ghi rằng effect đã xảy ra — vì trạng thái terminal được ghi cùng lúc
> với receipt, mà receipt thì không bao giờ tới.
>
> **Điều này loại bỏ cách dựng rẻ.** Một turn resume **không** thể bỏ qua effect
> bằng phép join `state = 'Succeeded'`, vì dòng đó là `DISPATCHING` cho một
> mutation đã hoàn tất. Cột dấu vết effect vì thế **không phải tối ưu, mà là
> điều kiện cần** — nó phải được ghi **tại lúc mutation xảy ra**, độc lập với
> việc có kết quả trả về hay không.
>
> Nó cũng giải thích vì sao `composition/recovery.rs:127-134` từ chối resume:
> `DISPATCHING` là một trong ba trạng thái bị chặn, và sự từ chối đó **đúng** —
> vì trong dòng ghi thế, *"có thể chưa xảy ra gì"* và *"đã xảy ra, mất
> receipt"* là **một** trạng thái không phân biệt được. P2.2 là việc làm chúng
> phân biệt được.

Bảng dưới đây là **suy luận từ chuỗi gọi**, chưa phải kết quả đo:

| mắt xích | `file:line` |
|---|---|
| `run_turn` truyền cứng `coding_step = false` | `execute_turn.rs:104` |
| `coding_step=false` ⇒ `completion_action` trả `Complete`, không `WaitForTools` | `transition.rs:25-38` |
| reconcile đưa `Dispatching`/`Dispatched` → `OutcomeUnknown` | `tools/pipeline/reconcile.rs:44-70` |
| resume chặn 3 trạng thái đó, finalize turn `Failed` ("replay forbidden") | `composition/recovery.rs:100-135` |
| `FaultPoint::AfterToolEffect` chỉ tồn tại dưới nhánh `WorkspaceMutation` | `tools/pipeline/execution.rs:351-355` |

Kết luận: một turn `chat` hiện tại **không đi tới được nhánh dispatch một
mutation**. Đó là lý do vế "chat phát lại tool call" của T.14 không thành lập, và
cũng là lý do `AfterToolEffect` **không nổ** trên canary.

> **ĐÍNH CHÍNH PHẠM VI (2026-09-30): kết luận trên chỉ đúng cho `chat`.**
> Nhánh `coding_step = true` **có sống trong production**, và tôi đã từng đoán
> ngược lại trước khi mở đọc. Ba mắt xích, đều đã mở và đọc:
>
> | mắt xích | `file:line` |
> |---|---|
> | coding loop truyền `coding_step = true` | `agent/wind-agent/src/execution/execution_loop/step.rs:172` |
> | composition **dựng** loop: `CodingLoop::new(...)`, giữ ở `pub coding` | `runtime/wind-runtime/src/composition/tooling.rs:380`, `:270` |
> | facade **gọi** nó: `self.core.tooling.coding.run(...)` | `runtime/wind-runtime/src/facade/agents.rs:253`, `:417`, `:689` |
>
> Nên vế ngăn `chat` phát lại tool call **không đại diện cho toàn bộ sản phẩm**.
> Benchmark Terminal-Bench đi qua `chat`, nên nó **về nguyên tắc không quan sát
> được** rủi ro mà P2.2 nêu — không phải vì rủi ro không có, mà vì phép đo nằm
> ngoài đường đi của nó. Đây là dạng lệch phạm vi đo đã gặp ở §17.2 (Lỗi A/B/C).

> **Một claim của sub-agent là sai, tôi đã tự kiểm và ghi lại vì nó lọt vào tài liệu
> khác.** `p2_2_effect_dedup_probe.rs:209` viết `execute_tool_batch` là *"the sole
> caller of `ToolDispatch::dispatch_call`*. Sai: `verification/runner.rs:129` là
> call site thứ hai trong production. Điều này **không lật** kết luận P2.2 — nhánh
> verification cũng không mang `WorkspaceMutation` — nhưng lập luận phải viết lại
> thành *"chat không tới được nhánh dispatch **mutation**", chứ không phải *"chat
> không dispatch gì cả"*.

Vậy **vế nào của T.14 còn là việc**: cột dấu vết effect trên hàng `request`, và
một bộ chặn ở mức tool call.

**Quyết định (2026-09-30, đã chốt — người dùng giao quyền hoàn thiện mà không hỏi):
DỰNG.** Lập luận, theo đúng thứ tự sức mạnh:

1. **Nhánh có sống trong production** (bảng ba mắt xích ở trên). Dựng chặn cho một
   nhánh chết là lãng phí; dựng cho một nhánh sống là thu hẹp đúng chỗ hở.
2. **Phép đo hiện tại không thấy được rủi ro này.** `lost_work_turns = 0` được đo trên
   Terminal-Bench, mà Terminal-Bench đi qua `chat`. Cổng xanh **không** phải bằng
   chứng rằng cơ chế chống phát lại effect hoạt động — nó chỉ nói rằng trên một đường
   đi mà vấn đề không xảy ra. Gọi cổng đó là bằng chứng cho cơ chế là **tự lừa mình**.
3. **Không dựng thì rủi ro chỉ chờ một thay đổi dây chuyền.** Chỉ cần ai đó nối
   `coding` vào một entry point thứ hai là lỗ hổng mở ra, và không có gì chặn.

Điều này **không** có nghĩa P2.2 nên chen ngang P0/P1. Thứ tự đúng: làm nó **sau
P1**, và làm nó ở **đường `coding`**, vì đó là nơi rủi ro nằm. Một probe trên `chat`
sẽ **xanh giả** — đó chính là cái bẫy mà `p2_2_effect_dedup_probe.rs:28-31` đã
tự cảnh báo bằng dòng chữ *"NOT RUN"*.

#### 17.9 Trạng thái cổng sau T.17

| cổng | trước | sau |
|---|---|---|
| `lost_work_turns = 0` | "bị key chặn, chưa đo" | **đo rồi, đạt** — `eligible 191, value 0, met: true` (`gates.json`, sinh lại 2026-09-30; bản in cũ ghi 161). Còn thiếu ≥3 lần chạy, và campaign 12 task `mimo12-r1-20260930` là lần 1. |
| `ttft_coverage > 90%` | "chưa có cột, không đo được" | **ĐẠT — 17/17 run đã nối cột** (mẫu số `COMPLETED`, commit `688ff93`; kém nhất 93,3%, đa số 100%). Con số gộp 19,0% trên toàn corpus là **vô nghĩa**: nó trộn 37 run binary chưa nối cột (0%) với 17 run đã nối. Ngày 2026-09-30 gộp ra 82,5% nhưng quy hết 66 request hụt: 50 + 13 thuộc hai run đối chứng `7164cf4`, 3 thuộc HEAD. Loại 63 → **311/314 = 99,0%**. Ba request còn lại là reasoning bị cắt ở trần, đúng theo thiết kế `model_step.rs:311-319`. Xem §17.7 |
| TTFT trong ngân sách 300 s | "chưa đo" | max 216,9 s, **0** vượt. |
| `tool_call_id` lặp | "chưa biết `chat` tái vào có lặp không" | **0 lặp** trên 3298 / 3236 / 2699 dòng, `databases_with_repeats: []` (`tool_call_id_repeats.json`). Tiền đề thiết kế của vế 3 **đã đo**. |
| `precondition_repeat_rate` | "bị key chặn" | **Đỏ khi gộp: 0,130** (13/100) — nhưng **87/100 sự kiện đến từ ba run cũ** (`p43-abs-path` 68, `p37-union-30` 13, `p37-union-smoke` 6), và `p43-abs-path` chính là run dùng chẩn đoán lỗi absolute path, nên 68 lỗi đó là triệu chứng của bug **đã sửa**. Theo ngày: 09-16 = 0,318; 09-27 = 0,097; **09-30 = 0,000**. Bỏ ba run cũ: 0,077. **Không kết luận "đạt"** — n=2 không đủ lập tỉ lệ. Đây là **nợ đo**, không phải bug đỏ. Xem §3 mục 2 |
| `stale_overwrite_incidents` | "bị key chặn" | `value: null` vì corpus có **0 dòng** `file_checkpoints` — `"không quan sát được"`, **không** phải `"đạt"`. |
| `cost_per_success` | "bị key chặn" | `cost_usd 0,0148` trên **3121** dòng usage (bản in cũ: 0,0147666 trên 2751 — `gates.json` đã sinh lại 2026-09-30), nhưng `value: null` vì **không có task nào đạt** để lấy mẫu số. Vướng là tử số bằng 0, không phải key. |
| OpenRouter | (không nhắc) | **đã đóng** — 0 bản ghi `xiaomi`, chết trước network. |

Dòng tóm lại: **không cổng nào còn bị key chặn.** Cái còn lại là cổng đỏ khi
gộp nhưng bằng 0 ở ngày gần nhất (`precondition_repeat_rate` — xem §3 mục 2), và
hai cổng không quan sát được (`stale_overwrite_incidents` cần một corpus có dòng
`file_checkpoints`; `cost_per_success` cần một task đạt, tức cần agent mạnh hơn chứ
không cần credential). **P2.2 không còn là quyết định treo** — đã chốt **dựng**, ở
đường `coding`; xem §17.8.

---

## 0. Ba lỗi thiết kế của bản 1 — đã rút lại

Bản 1 nói ba điều sai về quan hệ nhân quả. Không phải lỗi diễn đạt.

### 0.1 Cancellation ≠ recovery

Bản 1 viết: *"Request chết làm mất turn → thêm cancel 100 ms → `lost_work_turns = 0`."*
Quan hệ nhân quả này **không có cơ sở**. Bounded cancel làm một việc: dừng nhanh
thứ đang chạy. `lost_work_turns` đo việc **đã mất**. Dừng sớm hơn không lấy lại
việc.

Muốn `lost_work_turns = 0` cần năm thứ, trong đó chỉ một thứ nằm trong cancel:

| Cần có | Là cancel? |
|---|---|
| Giữ được trạng thái đã commit | Không |
| Phân biệt request retry được với request đã phát sinh effect | Không |
| Resume từ checkpoint phù hợp | Không |
| Không thực lại tool đã hoàn tất | Không |
| Ngừng nhận kết quả đến muộn sau khi turn đã huỷ | Không |
| Dừng thứ đang chạy | **Có** |

→ **Tách thành hai hạng mục, hai cổng riêng.** P2.1 (cancellation) và P2.2
(recovery). Không được dùng cổng của hạng này để nghiệm thu hạng kia.

Hai điều bản 1 nói quá:

- **"~30 dòng"** — chưa xác định đường truyền thật. Chuỗi cần là
  `CLI cancel → durable state → IPC/event/polling → worker sở hữu turn → token`.
  `signal_cancel` (`agent/wind-agent/src/cancellation/registry.rs:29-37`) chỉ
  đạt được tới process đang giữ token. Cross-process cần một kênh mà chưa
  chứng minh là có. **Ước lượng lại sau khi trace đường truyền.**
- **"100 ms rồi abort cứng"** — `abort()` **không** ngắt được
  `spawn_blocking` đã bắt đầu, cũng không ngắt syscall đang chờ I/O. Codex
  dùng 100 ms vì họ có `OrCancelExt` bao quanh mọi `await`
  (`codex-rs/async-utils/src/lib.rs:19-37`) và phần lớn thời gian chờ nằm ở
  await, không ở blocking pool. WindAgent chưa có tầng đó. **100 ms là tham số
  cần đo, không phải mặc định an toàn.**

### 0.2 Fuzzy matching ≠ precondition hash

Bản 1 gộp ba vấn đề độc lập thành một. Chúng tách bạch:

| Cơ chế | Chống cái gì |
|---|---|
| `expected_hash` | File đã đổi kể từ lúc agent đọc — **race đúng** |
| Khớp ngữ cảnh mơ hồ | Đoạn trích dẫn lệch whitespace/dấu câu — **sai chính tả** |
| Schema `create` | Hợp đồng tool ≠ implementation |

Đổi cách tìm đoạn văn bản **không** sửa precondition race. Bỏ kiểm tra hash để
hết lỗi là biến lỗi nhìn thấy được thành ghi đè âm thầm — vi phạm `INV-64`
(approval scope không tự mở rộng) và `INV-89/90` (canonicalize trước
authorization).

Và claim *"verify toàn bộ trước khi ghi ⇒ không có partial write"* **sai về
bảo đảm**. Preflight không chặn được ba thứ: file đổi sau preflight (TOCTOU),
ghi file thứ hai thất bại sau khi file thứ nhất đã sửa, và hệ thống file không
có transaction. Cần tách bốn tầng bảo đảm, xem §3.2.

Chuẩn hoá Unicode cũng không vô hại: en-dash → `-` và curly-quote → `'` sai
trong string literal, comment, hoặc test fixture. Phải bật theo quyết định
tường minh, không mặc định.

### 0.3 `AgentPath` không thay thế state machine

Bản 1 đề xuất *"Thay `AgentState` 13 state bằng `AgentPath` của Codex"*. Đây là
sai về loại. `/root/reviewer` trả lời **"agent nào?"** — nó không trả lời agent
đang chạy, đang chờ approval, đã thất bại, hay đã thu hồi tài nguyên. Địa chỉ
và vòng đời là hai khái niệm độc lập.

→ **Rút đề xuất thay thế.** Đề xuất đúng là: **xoá scaffold sau khi kiểm
dependency**, hoặc nối vào một máy chạy thật. Quyết định dọn code, không phải
chọn cơ chế thay thế. Nếu sau này cần địa chỉ phân cấp thì `AgentPath` vẫn là
ứng viên tốt — nhưng là *bổ sung*, không phải *thay*.

Cùng lý do: bản 1 viết *"Mission của WindAgent **phải** là state trên
session"*. Câu này suy ra từ cách Codex tổ chức, không phải từ vòng đời sản
phẩm WindAgent. Một mission có thể hợp lý khi cần nhiều session, nhiều lần thử
và tiếp tục qua nhiều ngày. **Để mở, chốt theo vòng đời sản phẩm.**

---

## 1. Chỉ giữ lại: những phần đã qua phản biện

Bốn quyết định giữ nguyên, vì phản biện đồng ý:

1. **Không rewrite agent loop.** Sửa lịch sử, output, hợp đồng tool và
   cancellation rẻ hơn framework.
2. **Gỡ tool advertised mà không dispatchable.** Lỗi trực tiếp trong giao
   diện model sử dụng.
3. **Đo lường trước khi tối ưu.**
4. **Hoãn policy DSL và compaction.**

Phần "theo ROI đo được" của bản 1 bị rút lại: một microbenchmark tool và một
task thất bại **không đủ** xác định ROI toàn hệ thống. Thứ tự dưới đây theo
**thứ tự phụ thuộc**, không theo ROI.

---

## 2. Chỉ số đích, định nghĩa chặt

Bản 1 dùng chỉ số quá yếu hoặc đo nhầm thứ. Bảng chính thức:

| Chỉ số | Định nghĩa | Cổng | Thay cho bản 1 |
|---|---|---|---|
| `lost_work_turns` | Turn chết **sau khi** đã có ≥1 hành động có tác dụng VÀ ≥3 model call | = 0 trên 12 task từng fail, chạy **≥3 lần** | "12 task" một lần — nhiễu |
| `ttft_coverage` | Tỉ lệ request đủ điều kiện có `first_token_at` khác NULL | **>90%**, không phải ">0" | "có trên >0 request" |
| `ttft_definition` | `first_token_at` = **first visible content event** (`TextDelta` hoặc `ToolCallStarted`), *không* phải first response event | Ghi rõ trong schema | gộp chung |
| `precondition_repeat_rate` | Số lần **cùng một** `PRECONDITION_MISMATCH` lặp lại không đổi cách gọi | ≈ 0 | "PRECONDITION_MISMATCH = 0" |
| `stale_overwrite_incidents` | Số lần ghi đè thay đổi đồng thời mà không phát hiện | **= 0, tuyệt đối** | không có — đây là mất an toàn |
| `task_success` | Task đạt, chạy nhiều lần, báo kèm CI | tăng có ý nghĩa thống kê | "reward 1 task > 0" |
| `cost_per_success` | Token tính phí / số task đạt | không tăng | không đo |
| `blocked_turn_rate` | Turn dừng ở trạng thái chờ người dùng quá lâu | giảm mà success không giảm | không đo |

**Cache-read 75,1%** (`benchmark_runs/reports/TB21_BASELINE_P40.md:71-76`) là
**chỉ số phụ**, không phải cổng. Cache cao vẫn có thể chậm và đắt. Bản 1 dùng nó
làm cổng nghiệm thu cho compaction — sai hướng. Nó chỉ là cảnh báo hồi quy kèm
theo.

---

## 3. Các cơ chế Codex còn giữ, đã sửa

### 3.1 Huỷ có giới hạn (P2.1 — *không* phải recovery)

Codex: root token mỗi task (`codex-rs/core/src/tasks/mod.rs:311`),
`child_token()` mỗi lớp, rồi grace rồi abort —
`core/src/tasks/mod.rs:952-960`, hằng `GRACEFULL_INTERRUPTION_TIMEOUT_MS = 100`
ở `:70`.

Codex chọn 100 ms vì mọi `await` đều bọc `OrCancelExt`
(`codex-rs/async-utils/src/lib.rs:19-37`) và hệ quả là phần lớn thời gian chờ
nằm ở await, không ở blocking pool. WindAgent chưa có tầng đó.

Ba việc, **sau khi trace đường truyền cross-process**:

1. Xác định kênh thật: `wind cancel` (tiến trình khác) → durable → ? → worker
   sở hữu turn → `CancelToken`. `ExecutionCancels::signal` đã tồn tại
   (`agent/wind-agent/src/control/handler.rs:463`) — kiểm tra nó có phủ đường
   CLI không trước khi viết mới.
2. Bọc `ModelPort::stream` (`agent/wind-agent/src/ports/model_port.rs:138`)
   bằng `select!` với token. **Không dùng `abort()` như cơ chế chính** — nó
   không ngắt được `spawn_blocking`.
3. Đo grace thực tế trên `LiveProcess::wait`
   (`infrastructure/platform/wind-platform/src/os/windows/launcher.rs:120-145`,
   hiện chờ tối đa 5 s để cây tiến trình chết ở `:159-169`), rồi đặt hằng.

**Cổng:** interrupt latency p95 đo được trên cây Windows thật, **và** task chạy
`cargo test` dài bị dừng đúng. Không dùng cổng `lost_work_turns` ở đây.

### 3.2 Ghi file: bốn tầng bảo đảm, tách bạch (P3.1)

WindAgent hôm nay: `write_file` khai `"create": {"type":"boolean"}` trong schema
nhưng **không `execute` nào đọc**
(`infrastructure/adapters/wind-adapters/src/tools/concrete/mutate.rs:94-113` chỉ
có hai nhánh). Hệ quả đo được: model lặp `write_file` 22 lần, mỗi lần
`PRECONDITION_MISMATCH`, file ghi đúng 1 lần, reward 0,0 —
`docs/bench-remediation-plan.md:440-488`.

Codex tránh *đúng* lớp lỗi này bằng `apply_patch` có ngữ cảnh neo. Nhưng theo
§0.2, **chỉ lấy phần khớp ngữ cảnh, không lấy phần bỏ precondition**. Tách
bốn tầng:

| Tầng | Codex làm gì | WindAgent cần gì |
|---|---|---|
| 1. Hợp đồng | Không có `write_file`; mọi sửa qua `apply_patch` | Quyết định rõ: hỗ trợ `create` hay bỏ khỏi schema. **Sửa cái này trước** — model đang bị dạy dỗ sai |
| 2. Xung đột | `verify_apply_patch_args_with_mode` resolve từng hunk với file thật (`core/src/tools/handlers/apply_patch.rs:305-315`) | Giữ `expected_hash`. Khi stale, trả lỗi **có hướng dẫn**: đọc lại + hash hiện tại |
| 3. TOCTOU | `write_permissions_for_paths` tính trước toàn bộ quyền (`apply_patch.rs:216-264`) | Cần thêm: re-validate ngay trước ghi. WindAgent **đã có** `revalidate_paths` (`infrastructure/adapters/wind-adapters/src/tools/pipeline/execution.rs:301-308`) — tái dùng, không viết mới. *(T.12: bản nháp của mục này trích `runtime/wind-security/.../execution.rs`; thư mục đó không còn file đó.)* |
| 4. Atomicity | Một tool call, một diff event | Phải nói rõ mức nào: **atomic từng file** (đang có) vs **atomic toàn patch**. Multi-file KHÔNG thể atomic trên filesystem thường. Tài liệu hoá giới hạn thay vì hứa — **đã có** (`mutate.rs:258-261`) |

Về fuzzy match — chỉ lấy 2 lớp đầu, **không lấy lớp Unicode**:
`codex-rs/apply-patch/src/seek_sequence.rs:15-121` có exact → `rstrip` → `trim`
→ chuẩn hoá dấu câu Unicode. Bỏ lớp thứ tư. Bật lớp 1–3 chỉ khi **không có nhiều
vị trí khả dĩ**; nhiều vị trí thì từ chối và trả lỗi.

Còn một chi tiết Codex đáng giữ: `exec_command` chạy
`apply_patch <<'EOF'…EOF` bị **chuyển hướng âm thầm** vào cùng pipeline
(`core/src/tools/handlers/apply_patch.rs:443-484`) — một code path, một tập
quyền, một UX approval.

**Cổng:** `precondition_repeat_rate ≈ 0` trên 12 task, **và**
`stale_overwrite_incidents = 0` tuyệt đối, **và** một test cố tình sửa file giữa
đọc và ghi phải bị bắt.

### 3.3 Tool song song: phải hơn `RwLock` (P3.2)

Đo được: 40,9 / 80,8 / 162,8 / 324,3 ms cho N = 1/2/4/8 với dispatch 40 ms —
`agent/wind-agent/src/execution/tool_step.rs:79-115`. Bốn rào chắn liệt kê ngay
trong doc-comment đó; thiết kế thay thế đã được viết ra nhưng chưa làm
(`:107-114`).

Codex làm hai việc, nhưng **hai việc đó không đủ** cho WindAgent:

1. `FuturesOrdered` cho kết quả (`codex-rs/core/src/session/turn.rs:2576`).
   Giữ thứ tự model phát ra.
2. Cổng `RwLock<()>` (`codex-rs/core/src/tools/parallel.rs:50,205-209`).
   Đọc lock cho parallel-safe, ghi lock cho serial.

Bổ sung — năm khoảng trống `RwLock` không bịt được:

- **Không giới hạn số reader.** `read()` không cap.
- **Thứ tự bắt đầu ≠ thứ tự effect.** Giữ thứ tự *kết quả* không giữ thứ tự
  *ghi*.
- **Bọc hàm sync bằng `async` không làm nó non-blocking.**
  `DispatchPort::dispatch_call` là trait method sync
  (`agent/wind-agent/src/ports/tool_port.rs`).
- **Vòng đời approval qua restart.** Batch đang chờ thì resume thế nào? Hiện
  `WaitingApproval` **bỏ rơi phần còn lại của batch**
  (`agent/wind-agent/src/execution/tool_step.rs:323-361`).
- **Ledger từng call trước effect.** `DISPATCHING` phải commit trước side
  effect cho từng call song song, không chỉ cho cả batch.

**Thiết kế đề xuất — dễ chứng minh hơn `RwLock`:**

> Chia batch thành nhóm read-only liên tiếp; chạy từng nhóm với concurrency
> hữu hạn; **xong nhóm mới chạy call effectful kế tiếp**; call effectful làm
> barrier.

Đây chính là thiết kế trong doc-comment sẵn có của chính repo
(`tool_step.rs:107-114`) — viết ra rồi chưa làm. Làm cái đã được nghĩ sẵn.

**"Read-only" chưa đủ để gọi là parallel-safe**: một tool đọc vẫn có thể dùng
tài nguyên chung không hỗ trợ đồng thời (index, process registry, git index).
Mỗi tool phải tự khai, mặc định là **không** an toàn — giống
`supports_parallel_tool_calls` mặc định `false`
(`codex-rs/tools/src/tool_executor.rs:123`).

**Cổng:** latency N=4 giảm, **và** bốn test tuần tự-hóa hiện có vẫn xanh
(thứ tự kết quả không đổi), **và** một test chứng minh ledger có
`DISPATCHING` cho từng call trước effect, **và** một test resume sau restart
với batch đang chờ approval.

### 3.4 Output: giữ head và tail (P1.4)

Tầng quyết định hiện tại thay **toàn bộ** payload:

```rust
// wind-tooling/src/execution/normalize_result.rs:14-25
if serialized.len() <= MAX_RESULT_DATA_BYTES { output.clone() }
else { json!({"truncated": true, "bytes": …, "note": "…see summary and artifact refs"}) }
```

32 KiB (`:10`). Vượt ngưỡng là mất *mọi* thứ, kể cả phần đầu thường chứa lỗi.
Test `normalize_result.rs:88-94` xác nhận đây là hành vi cố ý.

Codex có hai tầng, cả hai đều giữ head **và** tail:

1. **Lúc capture, trên byte thô.** Head/tail 50/50 tại capture —
   `codex-rs/core/src/unified_exec/head_tail_buffer.rs:9-20` (`HEAD_BUDGET =
   MAX/2`), trần 1 MiB (`unified_exec/mod.rs:80`). Marker *trong* payload:
   `\n... {n} bytes omitted ...\n` (`unified_exec/mod.rs:110-131`).
2. **Lúc render, trên token.** Middle elision 50/50 —
   `codex-rs/utils/string/src/truncate.rs:38-69`, chia đúng đôi ở `:126`,
   marker `…{n} tokens truncated…` ở `:131-137`.

Cộng `with_serialization_allowance(p) = p * 1.2`
(`codex-rs/utils/output-truncation/src/lib.rs:18`) chừa chỗ cho header, và vòng
lặp hội tụ trong `response_text`
(`codex-rs/tools/src/context.rs:550-575`) để không bị cắt hai lần.

Đây là **sửa tính đúngng**, không phải tối ưu: hiện tại model mất dữ liệu không
lường trước được.

---

## 4. Cửa sổ lịch sử: SQL đúng, nhưng cách sửa sai

**Đã kiểm chứng trực tiếp** —
`infrastructure/adapters/wind-adapters/src/persistence/agent/turn.rs:324-327`:

```sql
FROM turn_messages WHERE session_id = ?1
ORDER BY created_at, turn_id, ordinal LIMIT ?2
```

Lấy 500 message **cũ nhất**. Một session dài hơn 500 message đóng băng vĩnh viễn.

Nhưng bản 1 đề xuất "lấy 500 message mới nhất" là **sửa sai**, và sẽ làm hỏng
provider history. Lý do đã có trong code: `ToolExchange` có **field private**
với doc-comment *"One complete tool exchange. Fields are private: a call can
never exist without its result inside a context unit."*
(`agent/context/wind-context/src/history/unit.rs:36-42`), cùng `pair()` kiểm
id khớp (`:47-58`). Cắt ở ranh giới message có thể cắt đôi giữa tool call và
tool result — provider nhận lịch sử không hợp lệ.

**Sửa đúng:** đảo cửa sổ ở **mức unit**, không phải mức message, và dùng lại
`drop_oldest_units` (`history/unit.rs:288-297`) vốn đã bỏ trọn unit. Nghĩa là
sửa tại `agent/context/wind-context`, giữ nguyên SQL.

**Cổng:** session >500 message vẫn thấy turn mới; một test chứng minh không
message nào mồ côi; một test chứng minh cửa sổ không cắt đôi `ToolExchange`.

---

## 5. Working set: sửa phạm vi, bỏ tuyên bố "không tốn token"

Đã kiểm chứng. `ContextWorkingSet` được dựng tại
`agent/wind-agent/src/execution/working_set_tracker.rs:220-244`:

| Trường | Trạng thái | Pack có đọc? |
|---|---|---|
| `active_files` | **có** dữ liệu (`:222`) | **có** — sau **P3.3** (`pack/build.rs`, nhánh `active_files()`); dòng này ghi *"không tham chiếu"* là **trạng thái trước P3.3** |
| `active_symbols` | `Vec::new()` (`:223`) | có (`pack/build.rs:168`) ⇒ **section chết** |
| `changed_files` | có dữ liệu (`:224-229`) | có |
| `observations` | **có** dữ liệu (`:230`) | **không** — `pack/build.rs` không tham chiếu |
| `failed_verifications` | có dữ liệu (`:231-239`) | có |
| `resolved_questions` | `Vec::new()` (`:240`) | không có section |
| `unresolved_questions` | `Vec::new()` (`:241`) | có (`pack/build.rs:200`) ⇒ **section chết** |
| `hypotheses` | `Vec::new()` (`:242`) | có (`pack/build.rs:211`) ⇒ **section chết** |

Bản 1 nói "bốn trường rỗng" ở §6.2 nhưng roadmap nói "ba field" — mâu thuẫn
nội bộ. Số đúng **trước P3.3**: **4 trường rỗng**, **3 section pack chết**, **2
trường có dữ liệu nhưng không ai đọc**. **Sau P3.3** con số cuối là **1** — chỉ còn
`observations`; `active_files` đã được pack đọc.

Hai chỉnh sửa:

- **Bỏ tuyên bố "không tốn token".** Nối `observations` vào pack **tăng**
  token. Bản 1 sai ở đây. Phải đo `cost_per_success` trước/sau, không đo bằng
  niềm tin.
- **Trước khi nối, phải biết dữ liệu này sống bao lâu và ai chịu trách nhiệm.**
  `RuntimeObservation` có `path`/`detail`/`succeeded`/`mutating`
  (`history/unit.rs:77-86`) và `self.observations()` là **bounded cũ** (`:175`,
  "oldest…"). Nối vào pack mà không kiểm tra tuổi dữ liệu là đổ rác vào context.

**Cổng:** mỗi section có dữ liệu **khi có nguồn**, và rỗng hợp lệ khi không có —
không phải "3 section có nội dung". Cổng kiểu bản 1 khuyến khích điền dữ liệu vô
nghĩa để pass.

---

## 6. Phân loại: copy / adapt / chỉ lấy ý tưởng

Bắt buộc trước khi hấp thụ code. **Apache-2.0** cho phép cả ba, nhưng "copy"
nghĩa là giữ dấu vết tương minh.

| Hạng mục | Phân loại | Lý do | Ghi chú pháp lý |
|---|---|---|---|
| `ToolExchange` (unit) | **copy** (`unit.rs:36-73`) | Đã có sẵn trong repo | — |
| Head/tail buffer + middle elision | **adapt** | Thuật toán 4 dòng, cần hợp nhất với spill artifact hiện có | Giữ header `NOTICE` Apache nếu copy nguyên văn `truncate.rs` |
| `seek_sequence` lớp 1–3 | **adapt** | Bỏ lớp Unicode normalization | |
| Cổng `RwLock` tool | **chỉ ý tưởng** | Thay bằng thiết kế nhóm read-only (§3.3) | |
| `FuturesOrdered` | **copy** (một dòng import) | Đúng là thứ cần | Thêm vào `Cargo.toml` |
| Grace-then-abort | **chỉ ý tưởng** | `abort()` không ngắt được blocking; số 100 phải đo | |
| `TurnComplete{error}` vs `TurnAborted` | **chỉ ý tưởng** | Khác biệt sự kiện, không phải mã | |
| `AgentPath` | **chỉ ý tưởng**, hoãn | §0.3 | |
| Bảng quyết định approval | **adapt** | Cần hợp với `PolicyEngine` 4 mức hiện có | |
| `prefix_rule` + self-test | **copy** DSL, **adapt** evaluator | Cần crate `starlark` — cân nhắc lại ở P4 | Giữ `NOTICE` |
| Compaction | **chỉ ý tưởng** | §8 | |
| Config layer stack, TUI, code mode, cloud tasks | **không lấy** | §9 | |

**Cách cập nhật về sau:** upstream đã có `AGENTS.md` yêu cầu chạy
`just write-config-schema` khi đổi config type. Mỗi mục "copy" ở trên cần một
dòng trong `docs/architecture/ai-navigation.md` trỏ về SHA upstream, để khi
Codex đổi hành vi ta biết phải xem lại.

---

## 7. Lộ trình — theo thứ tự phụ thuộc

Bản 1 ghi "theo ROI đo được". Đã rút lại: thứ tự dưới đây theo **thứ tự phụ
thuộc** — mỗi hạng mục chỉ mở được khi hạng trước có bằng chứng.

### P0 — Chốt bằng chứng

| # | Việc | Cổng | Ước lượng |
|---|---|---|---|
| P0.1 | Pin SHA đầy đủ cả hai repo vào đầu tài liệu này | SHA có trong tài liệu | ~~0,5 ngày~~ → **XONG** (kiểm lại 2026-09-30: `d592aa05…` **tồn tại thật** — `git cat-file -t` → `commit`, resolve ra `d592aa0 feat(delegation): verify cha ben vung + mo kha may may_spawn`. Đầu tài liệu dòng 6–13 pin cả hai repo và ghi rõ đây là SHA **nền**, không phải HEAD) |
| P0.2 | Nối `mark_streaming`; định nghĩa `first_token_at` = **first visible content event** | `ttft_coverage > 90%` — **ĐẠT: 17/17 run đã nối cột** (mẫu số `COMPLETED`; kém nhất 93,3%, đa số 100%). Con số gộp toàn corpus (19,0%) **không dùng được** — trộn 37 run binary chưa nối với 17 run đã nối, và không run nào rơi vào khoảng giữa. TTFT p50 6,9 s, p95 78,0 s *nearest-rank n = 57*, max 216,9 s, **0** vượt 300 s. Xem T.17 §17.4 và §17.7 | ~~1–2 ngày~~ → **XONG** (cổng đo lại theo `COMPLETED` và `met` tính thật, commit `688ff93`; còn tồn đọng một **quan sát**: `first_token_at IS NULL` nay giải mã được thành "model chỉ sinh reasoning rồi bị cắt ở trần" — chế độ hỏng chưa có tên) |
| P0.3 | Lưu baseline có thể tái chạy: **fix `.gitignore`** | Cổng **đã viết ngược chiều**, đã sửa: `git check-ignore` phải trả **1** cho `benchmark_runs/harness/wind_harbor/wind_agent.py` (muốn track) và **0** cho `benchmark_runs/terminal_bench_2_1/compare_20260928` (muốn ignore). Xem T.2 mục 3 | **CỔNG ĐẠT, VIỆC CÒN DỞ** — vá `.gitignore` xong (hai tầng, commit `2b18f25`), đo lại 2026-09-30: `1/1` và `0/1`, cả hai đúng. Nhưng 24 file harness vẫn **chưa commit**, nên baseline vẫn chưa nằm trong bản theo; chốt P0.3 khi đợt commit gộp chạy xong |
| P0.4 | Trace đường truyền cancel cross-process thật; **chốt hằng grace sau khi đo** | Có bản đồ 3 đường cancel + đo latency trên Windows | **CỔNG ĐẠT** — bản đồ 3 đường ở T.4; đo ở T.8; hằng đã chốt: `POLLER_JOIN_GRACE = 500 ms` tại `agent/wind-agent/src/cancellation/in_flight.rs:94` (đọc lại 2026-09-30, đúng như §0.1 dẫn). **Ba file test đo đã commit** (`f58dfa6`): `runtime/wind-runtime/tests/p04_cancel_unwind.rs`, `infrastructure/platform/wind-platform/tests/cancel_kill_latency.rs`, `cancel_channel_latency.rs`; 5 test xanh. Số trong bảng T.8.1 phải đọc cùng nhãn "trước bridge" của nó — xem T.8.1 |
| P0.5 | **Sửa build musl**: `wind-capture` thành dep target Windows của `wind-runtime`, gate `mod course` theo `cfg(windows)` | `cargo build --release --target x86_64-unknown-linux-musl -p wind-cli` xanh từ một checkout sạch, và `first_token_at` ghi được trên binary đó (`ttft_coverage > 0`) | **đạt** trong worktree (cross-compile `Finished release` 2m46s, artifact 21.692.024 B, `ttft_coverage = 0,846`) — về **Windows**: `cargo check -p wind-runtime --locked --all-targets --features system-gates` xanh 38,05 s, `wind-capture`/`wasapi`/`windows-capture` vẫn vào danh sách build ⇒ `cfg(windows)` giữ nguyên module `course` và cả 30 test gated đều compile. **Đã commit `6d93a71`** |

> **Đã đo một nửa, và nửa đó làm đảo thứ tự của P2.1.** Bản đồ 3 đường cancel
> xong; latency transport xong (T.4). Nhưng hằng grace phải suy từ *unwind*, mà
> unwind chưa đo được khi đường huỷ cross-process còn đứt. Tách P0.4 thành P0.4a (trace +
> transport — xong) và P0.4b (đo unwind — **sau** P2.1a), rồi mới chốt hằng ở
> P2.1b.
>
> **Chuỗi phụ thuộc đó đã chạy hết (2026-09-30).** P2.1a nối kênh, P0.4b + P0.4c
> đo được unwind và cây tiến trình, P2.1b chốt hằng — `POLLER_JOIN_GRACE = 500 ms`
> với lý do nêu ở §0.1 (poller có thể kẹt trong `busy_timeout` của SQLite).
> Điều kiện "chờ P2.1a mới đo" không còn ràng buộc gì. Cái còn treo **không phải
> thứ tự**, mà là hai file test chưa commit.

P0.3 từng là bug đã biết: `/benchmark_runs/` đè lên chuỗi re-include, nên
`wind_agent.py` (44 935 byte, định nghĩa toàn bộ cấu hình benchmark) **vẫn
untracked**. Cả hai tầng đã vá và commit (`2b18f25`), và `git check-ignore` giờ
trả **1** cho nó — tức `.gitignore` đã thả. **Còn lại đúng một việc: file vẫn
chưa được commit**, nên nó vẫn chưa nằm trong bản theo. Đó là phần đang dở của
P0.3, và nó nằm trong đợt commit đang gộp các file chưa commit.

Comment cũ ở `.gitignore:26-31` mô tả trạng thái không còn tồn tại — đúng loại
lỗi `docs/audit/correction-log.md:195-199` cảnh báo: *một lý do giải thích nghe
có vẻ đúng*. Bản nháp còn viết nó ở `.gitignore:70`, một dòng nay trống.

### P1 — Sửa tính đúngng

| # | Việc | Cổng | Ước lượng |
|---|---|---|---|
| P1.1 | Quyết định hợp đồng `write_file`: hỗ trợ `create` hay bỏ khỏi schema | **ĐẠT — chọn "bỏ khỏi schema"** — `mutate.rs:364-383`: `create` không còn được quảng cáo ở bất kỳ mutation schema nào, vì không có nhánh nào đọc nó. Hành vi thật: ghi vào file không tồn tại là *tạo mới* và không cần precondition; ghi vào file **đã bị xoá** thì là **xung đột**, không phải tạo (`a_hash_for_a_deleted_file_is_a_conflict_not_a_create`). Test `a_create_escape_is_not_advertised_by_any_mutation_schema` quét **mọi** schema mutation, không chỉ `write_file`, để không nguồn schema nào mở lại lỗ hổng. 8 unit test trong `mutate.rs`; 2 test cốt lõi **xanh** | ~~1 ngày~~ → **XONG** |
| P1.2 | Cửa sổ lịch sử ở **mức unit**, dùng `drop_oldest_units` | **ĐẠT** — `drop_oldest_units` (`history/unit.rs:330`) và `units_from_windowed_history` (`:309`) đã có. Ba mệnh đề: *không cắt đôi `ToolExchange`* → `dropping_units_never_splits_a_tool_exchange`; *không message mồ côi* → `a_call_without_result_is_rejected` / `a_result_without_call_is_rejected` / `a_mismatched_pair_is_rejected`; ***session >500 message thấy turn mới*** → test **mới thêm** `a_session_longer_than_the_window_still_shows_the_newest_turn` (600 message, ngân sách cho 3 unit cuối, khẳng định turn mới còn lại). `wind-context` **137/137 xanh**. Lưu ý: `units_from_history` chia **một unit cho mỗi message**, không phải mỗi turn — test đầu tiên của tôi giả định 300 và đã đỏ, đúng ra | ~~1–2 ngày~~ → **XONG** |
| P1.3 | Head/tail 50/50 + middle elision có marker | **ĐẠT** — `bound_output` (`runtime/execution/wind-tooling/src/execution/normalize_result.rs:78`) giữ `head`/`tail` mỗi nửa `(MAX - OVERHEAD)/2` và ghi marker `truncated` / `omitted_bytes` / `note`. 4 test: `oversized_outputs_keep_both_ends` (đúng regression cổng nêu), `bounded_output_stays_under_the_cap`, `escape_heavy_content_does_not_blow_the_cap`, `multibyte_content_is_cut_on_a_char_boundary`. `wind-tooling` **26/26 xanh**. Comment `:70-77` ghi lý do hành vi cũ là **bug correctness** chứ không phải đánh đổi compactness: >32 KiB tới model chỉ còn bốn key, mất luôn phần đầu — nơi chứa lỗi đầu tiên cần chẩn đoán | ~~2 ngày~~ → **XONG** |
| P1.4 | Gỡ `delegate` khỏi roster hoặc nối nó; gỡ 9 integration tool khỏi schema | **ĐẠT** — `with_integration_tools` **bị xoá hẳn** (`pipeline/mod.rs:171-190`), không phải làm cho nó publish rỗng: nó từng chỉ nối vào `Vec` mà `tool_schemas()` đọc, còn `dispatch` chỉ resolve qua registry. Test `every_advertised_tool_is_registered_for_dispatch` (`tests/tool_pipeline.rs:537`) khẳng định trên **toàn bộ** tập được quảng cáo, không phải một tool — để không nguồn descriptor tương lai nào mở lại lỗ hổng chỉ bằng cách thêm vào `tool_schemas`. `tool_pipeline` **28/28 xanh**. Lưu ý: test nằm ở `tests/`, không ở `src/` — `pipeline/mod.rs` có **0** `#[test]`, nên đếm ở đó sẽ báo nhầm là chưa làm | ~~1–2 ngày~~ → **XONG** |

> **P1.4 xong theo hướng A (2026-09-29), xem T.5.** Cổng đã xanh thật:
> `every_advertised_tool_is_registered_for_dispatch` không còn `#[ignore]`.
> `delegate` giữ nguyên — nó đã depth-gated và được ghi rõ là no-op trung thực
> (`persisted: false`), tức vế đầu của P1.4 vốn đã là tiền đề sai.

P1.1 và P1.3 là sửa tính đúngng thuần: model đang bị dạy hỏng và đang mất dữ
liệu không lường trước. Không cần benchmark để biết là sai.

### P2 — Liveness và recovery

| # | Việc | Cổng | Ước lượng |
|---|---|---|---|
| P2.1 | Cancellation: nối kênh, bọc `ModelPort::stream`, đặt grace đo được | Interrupt p95 trên cây thật; test dừng `cargo test` dài | **Ước lượng lại sau P0.4** |
| P2.2 | **Recovery**: phân biệt request retry được vs đã có effect; resume không lặp effect | Test lỗi tại **từng điểm commit** (**đã đủ 14/14**); `lost_work_turns = 0` — **đã đạt** `eligible 191, value 0, met: true`, còn thiếu **≥3 lần chạy** (campaign `mimo12-r1-20260930` là lần 1) | **ĐÃ CHỐT: DỰNG** (2026-09-30). Nhánh `coding_step = true` **sống trong production** — `execution_loop/step.rs:172`, dựng ở `composition/tooling.rs:380`, gọi ở `facade/agents.rs:253/417/689` — nên chặn ở `chat` là chặn nhầm chỗ. Cổng `lost_work_turns = 0` **không** phải bằng chứng cho cơ chế này vì nó đo trên đường `chat`, nơi vấn đề không phát sinh. Làm ở **đường `coding`**; probe trên `chat` sẽ xanh giả | ~~3–5 ngày~~ → **sau P1. Probe đã chạy 2/2 xanh, và đo ra điều quyết định cách dựng (2026-09-30):** lúc crash, `tool_operations.state = "DISPATCHING"` trong khi `side_effect_class = "WORKSPACE_MUTATION"` **và file đã bị ghi**. Sổ không ghi effect đã xảy ra, vì trạng thái terminal đi cùng receipt mà receipt không tới. ⇒ **Cột dấu vết effect là điều kiện cần, không phải tối ưu**: phải ghi lúc mutation, không ghi lúc kết quả. Join `state='Succeeded'` sẽ **bỏ sót** một mutation đã hoàn tất — đúng ca nguy hiểm. Xem §17.8 |
| P2.3 | Ngừng nhận kết quả đến muộn sau khi turn huỷ | Kết quả đến sau huỷ không ghi đè state đã commit | 1–2 ngày |
| P2.4 | Tách `TerminalError` khỏi abort → `TurnComplete{error}` vs `TurnAborted{reason}` | Renderer phân biệt 2 tone; test cho cả hai | 1 ngày |

> **Tách P2.1 làm ba bước theo T.4, và phạm vi P2.1a rộng hơn một việc.**
> **P2.1a** dựng kênh (dùng named pipe sẵn có — kết nối dài hạn ~20 µp, mở-mới
> ~10,5 ms do `pipe.rs:474-479` ngủ 10 ms khi `ERROR_FILE_NOT_FOUND`; nên dùng
> kết nối dài hạn) **và** đổi `turn.cancel` bền vững từ ghi trạng thái terminal
> sang ghi request — bỏ việc thứ hai thì kênh có nối cũng vô dụng. **P0.4b** đo
> unwind. **P2.1b** mới chốt hằng grace. Làm 1 bước là chọn con số không có cơ
> sở.
>
> **P2.1a xong, nhưng không phải theo hình kế hoạch vẽ (2026-09-29), xem T.7.**
> Vế "ghi request" làm đúng như T.4 dự đoán. Vế "dựng kênh" **thừa**: turn chat
> chạy in-process trong chính process CLI (`facade/agents.rs:130`), nên không có
> process thứ hai để đứng ở `accept` — kênh sẽ không có bên nhận. Thay bằng cờ
> bền vững `turns.cancel_requested_at` (migration 0014) được đọc lại từ turn vốn
> đã nạp, **không tốn query thêm**.
>
> **[Cập nhật 2026-09-30] P2.1b và P2.1c cũng xong**, nên dòng "còn lại" ở trên
> đã hết hiệu lực: stream đang bay **đã** dừng được (xem T.7 mục 1–2 và
> `cancellation/in_flight.rs`), và hằng grace **đã** có. Trong ba bước P2.1,
> **còn đúng một cổng chưa đo: interrupt p95 trên cây thật** — cần dừng một
> `cargo test` dài, tức lại cần một lần chạy có model thật.

P2.2 là hạng mục **bản 1 đã nhầm với P2.1**. Không được giao P2.1 mà đòi cổng
của P2.2.

> **P2.2 đã được định nghĩa lại, và việc cần làm **ít hơn bản 1 tưởng rất nhiều**
> (T.14).** Bản 1 nói còn phải dựng harness fault injection "theo từng điểm commit"
> và ước lượng **3–5 ngày**. **Cả hai đều sai:** `FaultPoint` đã có **14** điểm có
> tên và **cả 14 đều đã có test crash** (`p33_windows_acceptance.rs:495` còn khẳng
> định cả hai vế của lo lắng: effect đã xảy ra, operation thành `OUTCOME_UNKNOWN`,
> và bản sửa của người dùng sau crash được giữ qua hai lần mở lại runtime). Phần
> còn lại là **rà** + dấu vết effect trên hàng request + dedup mức tool call.
> ~~Ước lượng còn lại: **1–2 ngày**, và một nửa bị key thu hồi chặn.~~ Cả hai vế đó
> đã lỗi thời: key không chết (T.17), và sau khi rà tiếp **hai vế còn lại đã được
> chốt** (2026-09-30) — dấu vết effect thì **dựng**, dedup thì **không dựng**; xem
> T.14 và §17.8.
>
> **Vế dedup đã đo, và khe thật hẹp hơn một bản kế hoạch dựng chốt chặn.** Khoá
> (`UNIQUE(tool_call_id)`), hàm tra cứu (`get_by_call`) và chỗ cần gọi (`dispatch`)
> đều **đã có**; cái thiếu là mắt xích. Test đo được chuỗi thật: một
> `tool_call_id` lặp sinh **approval thứ hai**, và effect lặp chỉ xảy ra **sau khi
> người dùng duyệt lần hai** — `UNIQUE` nổ *sau* effect, ở `tool_results`. Nên khe
> thật là **approval lặp không báo trùng** (legibility), không phải double-effect.
> Chưa dựng chốt chặn: nó là một truy vấn trên đường nóng cho *mọi* tool call, để
> phòng một sự kiện chưa chứng minh là xảy ra. Sự kiện đó **không xảy ra trong
> corpus** — turn `chat` không tái vào — nên muốn đo thì phải **tạo ra nó** bằng fault
> injection, chứ không phải chạy thêm campaign. Xem T.14.

> **[Cập nhật 2026-09-30] P3.3: `observations` không "treo" — nó được đổ đầy, không
> được render, và không bền. Ba sự thật, đều đã mở đọc:**
>
> | điều | `file:line` | trạng thái |
> |---|---|---|
> | được đổ đầy trong production | `agent/wind-agent/src/execution/working_set_tracker.rs:254` (`observations: self.observations()`) | ✅ |
> | không được render vào pack | `agent/context/wind-context/src/pack/build.rs:200-203` | **cố ý** — chúng mang cùng trường với file state trừ content hash, nên pack sẽ in cùng một bảng hai lần, lần thứ hai ít hơn |
> | không bền qua snapshot | `agent/context/wind-context/src/working_set/snapshot.rs:160-163` | **cố ý** — test khẳng định `restored.observations().is_empty()` |
>
> **Hệ quả, và đây là việc thật:** một turn bị resume **giữ** hai bảng file
> (`active_files`, `changed_files`) nhưng **mất** dấu vết quan sát. Nội dung pack
> sau resume vẫn đúng — nó chỉ không còn biết *đã thấy gì*.
>
> **Đã có test (2026-09-30), `agent/context/wind-context/tests/resume_pack_invariant.rs`,
> 2/2 xanh.** Bất biến *"resume phải giữ nguyên nội dung pack"* được khẳng định
> byte-for-byte. Nhưng chỉ khẳng định thế thì **thoái**: vì `observations` vốn không
> được render, hai pack luôn bằng nhau kể cả khi resume mất sạch mọi thứ mà pack
> tình cờ không in. Nên test có thêm phép đối chứng — pack phải **khác** đi khi
> working set khác — và một test thứ hai ghi tên khoảng hở: hai bảng file sống sót,
> dấu vết quan sát thì không, **đặt thành khẳng định có tên** để khi ai làm nó bền
> thì biết lật đúng chỗ.
>
> **Hai lần tôi kết luận sai trong lúc tra, ghi lại vì chúng cùng một dạng:**
> `apply_observation` có 12 call site và **không** call site nào ở production — nên tôi
> kết luận `observations` chết. Sai. Production dựng `ContextWorkingSet` bằng **struct
> literal** (`working_set_tracker.rs:245-266`), **không** đi qua `apply_observation`.
> *"Không có call site"* và *"không có dữ liệu"* là hai câu hỏi khác nhau, và câu thứ
> hai cần nhìn cách *dựng struct*, không phải *gọi hàm*.

### P3 — Hiệu năng, sau khi P1–P2 có số

| # | Việc | Cổng | Ước lượng |
|---|---|---|---|
| P3.1 | Ghi file: 4 tầng bảo đảm (§3.2) | **Một nửa đã xanh, một nửa là nợ đo.** Vế *test cố tình sửa file giữa đọc–ghi bị bắt* → **xanh** (`a_file_changed_between_read_and_write_is_caught_and_not_overwritten`, `a_fresh_hash_still_writes_and_replaces_the_file`). Vế `precondition_repeat_rate ≈ 0` → **0,130 khi gộp nhưng ngày gần nhất 0,000**; cái đỏ nằm ở ba run cũ, `p43-abs-path` chiếm 68/100 và là run dùng chẩn đoán chính lỗi đó. **Chưa kết luận "đạt"**: n=2. Vế `stale_overwrite_incidents = 0` → **không quan sát được** (0 dòng `file_checkpoints`) | ~~3–4 ngày~~ → **còn nợ một corpus có dòng `file_checkpoints` + một campaign đủ lớn để lập tỉ lệ** |
| P3.2 | Tool song song theo nhóm read-only, concurrency hữu hạn | Latency N=4 giảm; 4 test tuần tự-hóa vẫn xanh; test ledger từng call; test resume giữa approval | 3–5 ngày → **đóng, xem T.15** |
| P3.3 | Working set: nối `observations`/`active_files`, kiểm tuổi dữ liệu | **`active_files` xong** (+ sửa lỗi `changed_files` tầng tracker). Vế `observations`: **không phải "treo"** — nó được đổ đầy, không được render, và không bền. Chi tiết dưới. Vế `cost_per_success` **không có mẫu số** — $0,0148 trên 3121 dòng usage nhưng `value: null` vì *"không có task đạt để lấy mẫu số"* | 1–2 ngày → **XONG** — bất biến *resume giữ nguyên nội dung pack* đã có test: `agent/context/wind-context/tests/resume_pack_invariant.rs` (`a_resumed_turn_renders_the_pack_it_resumed_from`, `a_resume_keeps_the_file_tables_and_drops_the_observation_trail`), **2/2 xanh**. Test thứ nhất có chống thoái: nó khẳng định pack **khác** đi khi working set khác, nên phép bằng qua resume không trở thành điều hiển nhiên đúng với mọi cặp pack. Test thứ hai ghi tên **khoảng hở đã biết** (mất dấu vết quan sát) thành một khẳng định có tên, để khi ai sửa thì biết lật khẳng định nào |

> **P3.2 đo trước, và số đo đã đổi câu trả lời (T.15).** Cổng gốc đòi song song
> hoá; đo thật trên pipeline thật thì **gộp call đã thắng mà không cần thread**:
> bốn lần `read_file` riêng tốn 7.675 ms, gộp vào một `read_files` tốn 3.186 ms,
> trong khi overhead một nhóm 4 luồng chỉ 0.137 ms. Cả **hai vế cổng còn thiếu đã
> viết** (`DISPATCHING` trước effect; approval `PENDING` tiếp tục được bởi một
> `ToolPipeline` khác). Phần song song hoá **chưa bắt đầu**, và với số đo này nó
> chỉ còn đáng làm cho nhóm *ít gọi, mỗi call nặng* (`search_files` 23 ms) — không
> phải nhóm *nhiều gọi, mỗi call nhẹ* mà §3.3 mô tả.
>
> **P3.1: cổng test đã xanh** (25/25, T.12); hai chỉ số định lượng
> `precondition_repeat_rate` / `stale_overwrite_incidents` **không còn bị key chặn**
> và phải tách làm hai lý do: `precondition_repeat_rate` **đã đo và đỏ** —
> **0,1414**, 99 lần / 14 dư, `met: false`; còn `stale_overwrite_incidents`
> **không quan sát được** — corpus có **0 dòng** `file_checkpoints`, `value: null`,
> `met: null` (`gates.json:58-63`). Cả hai **không được đánh dấu xanh**, nhưng vì
> hai lý do khác nhau.

### P4 — Chỉ mở khi có bằng chứng

| # | Việc | Điều kiện mở |
|---|---|---|
| P4.1 | Compaction | §8 |
| P4.2 | Bảng quyết định approval + grant persist qua restart | P2 xanh, **và** đo `blocked_turn_rate` |
| P4.3 | `prefix_rule` DSL | P4.2 xanh, **và** chấp nhận thêm crate `starlark` |

**Ràng buộc từ tài liệu hiện hành, không được phá**
(`docs/bench-remediation-plan.md:1161-1174`): không nâng
`max_request_duration_ms` trước khi G1+G2+G3 xanh; không hạ
`first_token_timeout_ms` trước G2; không coi 1/10 vs 2/10 là so sánh được.

---

## 8. Compaction — giữ ở P4

Bản 1 đã đặt có điều kiện và điều kiện đó vẫn đúng:
`docs/bench-remediation-plan.md:1161-1174` liệt kê *"không bắt đầu Phase D
(context economics)"* — chứng minh bằng số rằng nó không phải nút thắt.

Số đo hiện có: `drop_step_fraction = 1.0`, 10/10 bước đều phải drop
(`target/context-economics-probe.json:159,317`); dưới `DropOldestHistory` một
tool exchange (~1159 token) đã vượt share 10% của 6912 = 691 token ⇒ history
luôn rỗng (`:176-189`); mất 2/4 loại tri thức khi drop (`:52-65`). Tức là có vấn
đề thật — nhưng chưa phải nút thắt số một.

**Cổng mở P4.1, cả bốn đều phải xanh:**

1. `lost_work_turns = 0` ổn định sau P2, ≥3 lần chạy. **Đã đạt một lần trên
   corpus** — `eligible 191, value 0, met: true`; campaign `mimo12-r1-20260930`
   là lần thứ nhất, còn 2 lần. *(Số liệu `gates.json` đã sinh lại ngày 2026-09-30
   nên `eligible` là 191, không phải 161 như bản in cũ.)*
2. `ttft_coverage > 90%` — **đã đạt: 17/17 run đã nối cột** (mẫu số `COMPLETED`,
   commit `688ff93`; kém nhất 93,3%). Con số gộp toàn corpus **không dùng được**:
   37 run chưa nối cột kéo nó xuống 19,0%. TTFT p50 6,9 s, p95 78,0 s
   *nearest-rank n = 57*, max 216,9 s, **0** vượt ngân sách 300 s.
   Vế *"không có TTFT thì không biết model còn chậm vì context hay vì provider"*
   **đã hết**: dữ liệu để tách hai thứ đó **giờ đã có**. Nhưng tôi **chưa chạy** phép
   so ấy, nên ở đây không kết luận được model chậm vì context hay vì provider.
3. `cost_per_success` đã đo trước/sau. **Còn nợ, nhưng không vì credential** — đang
   thiếu mẫu số vì chưa task nào đạt (corpus mới: 3121 dòng `model_usage`, $0,0148).
4. **Cache-read 75,1% chỉ là cảnh báo, không phải cổng.** Chấp nhận hồi quy
   cache nếu `task_success` tăng có ý nghĩa thống kê.

**Ba điều chỉnh sau phản biện:**

- **Không phải "không được ghi SQLite".** `INV-79` cấm compaction **mutate
  authoritative state** — không cấm lưu dữ liệu dẫn xuất. Bản 1 suy luận quá
  rộng. Summary có thể nằm trong bảng dẫn xuất, miễn không sửa
  `sessions`/`turns`/`turn_messages`.
- **Không áp "summary phải vai `user`" cho mọi provider.** Codex làm vậy vì
  model của họ được train để vậy (`codex-rs/core/src/compact.rs:64-65`).
  WindAgent nhiều provider — phải kiểm chứng theo model/protocol, hoặc chọn
  `assistant` cho provider không chấp nhận `user` cuối.
- **Thuật toán** (`codex-rs/core/src/compact.rs:649-740`): điền newest-first rồi
  đảo (`:671,725`); bỏ hết assistant/reasoning/tool; summary **cuối cùng**;
  `COMPACT_USER_MESSAGE_MAX_TOKENS = 20_000` (`:55`); hai ray —
  `min(user_limit, 0.90 × context_window)`
  (`codex-rs/protocol/src/openai_models.rs:525-536`) và chặn cứng ở
  `context_window × effective_percent`
  (`codex-rs/core/src/session/context_window.rs:84-110`). Reinject context ở
  anchor mà model mong đợi (`compact.rs:591-647`).
  Chỉ port **local summarization**; bỏ remote v2 và token-budget reset.

---

## 9. Không port

| Codex có | Vì sao |
|---|---|
| Restricted token + capability SID (`codex-rs/windows-sandbox-rs/src/token.rs:468-525`) | AppContainer của WindAgent **mạnh hơn cho threat model hiện tại** và có test chứng minh escape bị chặn. **Hạ mức tuyên bố bản 1:** một test chứng minh *một* lớp escape bị chặn, không chứng minh toàn bộ sandbox hay production runtime. Chỉ lấy ý *fail-closed khi policy không diễn đạt được* (`codex-rs/sandboxing/src/windows.rs:113-169`) |
| Code mode (V8) | Một process host V8, một broker lồng, một mô tả tool thứ hai. Lợi ích chưa chứng minh là nút thắt |
| TUI | Renderer Tauri đang sống: 8 tab, 37 command, 111 test Vitest, CI chứng minh binary nhúng renderer (`.github/workflows/ci.yml:470-497`) |
| Config layer stack | Đã có 4 file TOML theo capability + `ci-catalog`. Thêm layering là thêm bề mặt, không thêm năng lực |
| `features/` stage machinery, `cloud-tasks`, `agent-message-board`, `agent-roles`, `core-plugins` | Không có nhu cầu tương ứng trong `Plan_v1.md` |
| WFP / Windows Firewall per-account | Nặng, cần service + admin. `SP-01` tự liệt kê là chưa làm |

---

## 10. Các kết luận đã hạ mức chắc chắn

| Bản 1 nói | Bản 2 nói | Vì sao |
|---|---|---|
| "AppContainer mạnh hơn và đã an toàn" | Mạnh hơn *cho threat model hiện tại*, có bằng chứng cho *một* lớp escape | Một test không phủ toàn bộ sandbox |
| "Không có caller" | "Chưa tìm thấy caller bằng grep" | Symbol có thể còn được gọi qua trait dispatch, feature flag, generated code, hoặc binary khác. Cần kiểm tra 4 kênh đó trước khi xoá |
| "Không có event completed ⇒ latency không ghi ở đâu cả" | **Đã trả lời** — `first_token_at` được ghi thật: 57/59 request có giá trị, 2 request NULL đều `TIMEOUT` (chết trước token đầu), tức phân biệt đúng như thiết kế | Xem T.17 §17.4 |
| "Compaction không được ghi SQLite" | `INV-79` cấm mutate authoritative state, không cấm bảng dẫn xuất | Suy luận quá rộng |
| "Summary phải vai `user`" | Vàng với provider của Codex; phải kiểm chứng theo provider | Không phải quy luật phổ quát |
| "CI thiếu `needs:` là lỗi" | Rút lại. Job độc lập hoàn toàn chạy song song **đúng thiết kế**. Điều đáng nói là 0 `timeout-minutes` và 0 `concurrency` | `needs:` không phải yêu cầu |

**Sửa câu chữ số liệu.** Bản 1 viết *"`first_token_at` NULL trên 0/2595
request"* — câu tự mâu thuẫn. Nguồn
(`docs/bench-remediation-plan.md:527,1145`) viết **`first_token_at` khác NULL
trên 0/2595 request**, nghĩa là **cả 2595 request đều NULL**. Đã sửa thành
"0/2595 có giá trị khác NULL" ở P0.2.

---

## 11. Ràng buộc kiến trúc

Bảy gate trong `tests/architecture/` chạy máy. Những cái sẽ cắn:

| Gate | Rủi ro | Cách lách |
|---|---|---|
| `file_size` ≤400 healthy / ≤700 review / >1000 FAIL | `execution_loop/step.rs` đã lớn | Mọi cơ chế mới vào **file mới** dưới `execution/execution_loop/`, không nhồi |
| `ai_navigation` ≤2000 LOC, ≤1 capability chính, ≤6 file chính | Một "core kiểu Codex" sẽ vỡ ngay | **Không tạo capability mới.** Mọi cơ chế nằm trong `agent/wind-agent` và `agent/context/wind-context` hiện có |
| `forbidden_imports` | Cấm `rusqlite::`/`reqwest::`/`tokio::`/`clap::`/`tauri::`/`windows_sys::` trong `core/`; `sqlx::`/`hyper::`/`ureq::` cấm tuyệt đối | Logic compaction đặt ở `agent/`, **không** ở `core/`. `wind-kernel` và `wind-protocol` phải sạch tuyệt đối |
| `cyclic_dependencies` | `execpolicy` mới = crate mới | Thêm vào `agent/CAPABILITY.toml`, không tạo capability |
| `dependency_direction` | `execpolicy` cần tree-sitter để hạ `bash -lc` | Chỉ dùng cho PowerShell lowering nếu làm; nếu không thì parser thuần tuý không cần dep |
| `module_boundaries` | Cấm tên `service/manager/helper(s)/util(s)/common/misc/types` | Theo convention hiện có |

Generator `CAPABILITY.toml` **fail** nếu một bảng có hai writer, nếu crate nằm
ngoài `root`, hoặc nếu `dependencies` hỏng (`ARCHITECTURE.md:264-290`). Sửa mà
không regenerate là CI đỏ (`scripts/test.ps1:76-80`).

**Tiền lệ xấu không sao chép:** 38 workspace member, catalog phủ 34 crate — 4
member không thuộc capability nào, trong đó `apps/desktop-app`, tức binary ship
thật.

**Ba invariant chặn một rewrite sâu hơn kế hoạch này:** `INV-01` (Rust Core là
execution authority duy nhất), `INV-64` (approval scope không tự mở rộng),
`INV-79` (compaction không mutate authoritative state). Thêm `INV-052`
(`partial`: chưa có trần lifetime theo cha,
`docs/architecture/invariant-traceability.md:113`) nếu muốn chạy agent song
song.

---

## 12. Bảng tra nhanh

| Muốn cơ chế của | Ở đâu trong Codex | Hạng mục | Giai đoạn |
|---|---|---|---|
| Nối `mark_streaming`, định nghĩa TTFT | — (của WindAgent) | P0.2 | P0 |
| Đo grace cancel trên Windows | `core/src/tasks/mod.rs:952-960` | P0.4 → P2.1 | P0 → P2 |
| Khớp ngữ cảnh lớp 1–3 | `apply-patch/src/seek_sequence.rs:15-121` | P3.1 | P3 |
| Re-validate trước ghi | WindAgent **đã có** `revalidate_paths` | P3.1 | P3 |
| Nhóm read-only + concurrency hữu hạn | `core/src/tools/parallel.rs:50,205-209` *(chỉ ý)* | P3.2 | P3 |
| `FuturesOrdered` | `core/src/session/turn.rs:2576` | P3.2 | P3 |
| Head/tail 50/50 | `core/src/unified_exec/head_tail_buffer.rs:9-20` | P1.3 | P1 |
| Middle elision có marker | `codex-rs/utils/string/src/truncate.rs:38-69` | P1.3 | P1 |
| Cửa sổ lịch sử mức unit | `unit.rs:36-73` *(đã có)* | P1.2 | P1 |
| `TurnComplete{error}` vs `TurnAborted` | `core/src/tasks/mod.rs:844,1007` | P2.4 | P2 |
| Bảng quyết định approval | `core/src/exec_policy.rs:337-462` | P4.2 | P4 |
| `prefix_rule` self-test | `codex-rs/execpolicy/src/parser.rs:133-152` | P4.3 | P4 |
| Compaction | `codex-rs/core/src/compact.rs:649-740` | P4.1 | P4 |
| `AgentPath` | `codex-rs/protocol/src/agent_path.rs:15` | hoãn — §0.3 | — |

---

## 13. Đáp commit: những gì tôi tự quyết, và cái giá đã biết

### 13.1 Vì sao không tách theo hạng mục một cách máy móc

103 file chưa commit được chia theo **hạng mục kế hoạch**, không theo thư mục.
Nhưng P2.1a không nằm gọn trong một nhóm: nó thêm `cancel_requested_at` và
`cancel_reason` vào `TurnRow` (migration 0014) và `cancel_requested` vào
`TurnSnapshot`. Literal struct của Rust là **đóng** — thêm field nghĩa là mọi
chỗ khởi tạo phải set nó, không có chỗ nào được tha.

Đếm bằng `grep -rn 'TurnRow {\|TurnSnapshot {'` trên cây hiện tại: **13 chỗ
khởi tạo `TurnRow`** và **9 chỗ khởi tạo `TurnSnapshot`** (13 dòng grep trừ 1
dòng định nghĩa, 1 `impl` và 2 dòng khai báo kiểu trả về — chỉ literal mới bị
ép). Trong đó có 4 chỗ nằm ở file **chưa track**, nên chúng không tồn tại
trong index và không gây lan truyền cho commit nào. Còn lại:

| Chỗ khởi tạo | Nhóm | Xử lý |
|---|---|---|
| `repository.rs`, `caller_tx.rs`, `turn.rs`, `fixture.rs`, `testing.rs`, `latency_probe.rs` | P2.1a | trong commit P2.1a |
| `agent_cas.rs`, `approval_flow.rs`, `failed_request_cost.rs`, `p20_symbol_tools.rs`, `tool_ledger.rs`, `verification.rs` | P2.1a (fixture) | trong commit P2.1a |
| `turn_state_machine.rs`, `request_liveness.rs` | P1.1 / P2.1b | **gộp vào commit P2.1a** |
| `tool_pipeline.rs` (hunk 5) | P1.3 / P1.4 | **gộp vào commit P2.1a** |
| `deadline_probe.rs` (`cancel_requested: false`) | P2.3 | **gộp vào commit P2.1a** |
| **`tests/delegation_plan.rs`** | **WIP của bạn** | **không commit** |

| Chỗ khởi tạo | Nhóm | Xử lý |
|---|---|---|
| `repository.rs`, `caller_tx.rs`, `turn.rs`, `fixture.rs`, `testing.rs`, `latency_probe.rs` | P2.1a | trong commit P2.1a |
| `agent_cas.rs`, `approval_flow.rs`, `failed_request_cost.rs`, `p20_symbol_tools.rs`, `tool_ledger.rs`, `verification.rs` | P2.1a (fixture) | trong commit P2.1a |
| `turn_state_machine.rs`, `request_liveness.rs` | P1.1 / P2.1b | **gộp vào commit P2.1a** |
| `tool_pipeline.rs` (hunk 5) | P1.3 / P1.4 | **gộp vào commit P2.1a** |
| `deadline_probe.rs` (`cancel_requested: false`) | P2.3 | **gộp vào commit P2.1a** |
| **`tests/delegation_plan.rs`** | **WIP của bạn** | **không commit** |

Bốn dòng cuối nằm trong nhóm khác, nên chúng phải đi kèm P2.1a dù không thuộc
nó. `deadline_probe.rs` đòi thêm một bước: tại `-U3` dòng `cancel_requested:
false` (P2.1a) dính chung hunk với `commit_refused: AtomicBool::new(false)`
(P2.3) vì cách nhau 7 dòng ngữ cảnh. `pick_hunks.py` nhận thêm `--context N`
để tách được; đổi context là thay đổi số hunk, nên phải in lại danh sách hunk
chứ không dùng lại số của lần trước.

### 13.2 Commit P2.1a để lại đúng một target đỏ, và đã đo

`3b488ab` — 25 file, +415/−46. Kiểm chứng bằng worktree detach tại chính commit
đó, `CARGO_TARGET_DIR` dùng chung, `cargo check --workspace --all-targets
--all-features --locked`:

```text
error[E0063]: missing fields `cancel_reason` and `cancel_requested_at`
              in initializer of `TurnRow`
   --> infrastructure\adapters\wind-adapters\tests\delegation_plan.rs:192:18
```

**Đúng một lỗi toàn workspace, đúng chỗ dự đoán trước khi chạy** — nên phân
tích lan truyền ở §13.1 là đủ, không còn chỗ nào sót. Hai file WIP còn lại
(`delegation_join_production.rs`, `delegation_persistence.rs`) không khởi tạo
`TurnRow`/`TurnSnapshot` nên không vỡ.

Nhánh **đỏ** tại `3b488ab`, đúng hai dòng, cho tới khi WIP được commit. Vá:

```text
cancel_requested_at: None,
cancel_reason: None,
```

**Tôi chọn không vá.** Ràng buộc "đừng commit WIP của bạn" là rõ; sửa nó nghĩa
là commit vào một file bạn đang giữ. Đỏ tạm trên nhánh tích hợp cục bộ, có
nguyên nhân ghi trong commit và ở đây, rẻ hơn là vi phạm ranh giới đã được giao.
Nhánh tự xanh khi WIP đáp xuống. Đây là quyết định của tôi, ghi ra để bạn đảo
được.

### 13.3 Ba trích dẫn sai đã sửa, không nhân bản tiếp

Comment ở `cancellation/in_flight.rs` trích ba vị trí đã lỗi thời — đúng loại
bẫy mà `windagent-plan-citations-go-stale` ghi lại. Kiểm mở từng dòng thật:

| Trích cũ | Thật | Sai ở chỗ nào |
|---|---|---|
| `codex-adoption-plan.md:412` | `:436-439` | 412 là dòng bảng kết quả test, không phải yêu cầu "tần suất poll không đoán" |
| `persistence/agent/turn.rs:264-269`, `StorageTurns::get` | `turn.rs:35-41`, `TurnRepository::get` | vừa lệch dòng (P2.1a chèn 39 dòng trước đó) vừa sai tên struct |
| `execute_turn.rs:164-166` | `:165-167` | lệch một dòng, và 164 là dòng comment |

Sửa tại nguồn trong file, **không** sửa trong plan — theo đúng lý do đã ghi:
chép `file:line` từ plan vào code mới là cách tự đẩy ảo giác vào comment của
chính mình.

### 13.4 Cổng `cargo fmt` **đã đỏ sẵn**, không phải do việc này

`cargo fmt --all -- --check` là cổng CI (`.github/workflows/ci.yml:39-40`,
`scripts/lint.ps1:18`, `scripts/release-gate.ps1:49`). Chạy trên cây hiện tại:
**89 file lệch**. Trong 89 file đó có **77 file sạch ngay ở `HEAD`** — tức là cổng
fmt **đã đỏ sẵn trước khi chuỗi commit này bắt đầu**, không phải do nó. 12 file
còn lại là WIP delegation đang dở trong worktree (7 file tracked đang sửa + 5
file untracked), nên chúng không nằm ở `HEAD` và không được tính vào cổng.

Hai số này **đo được**, không phải ước lượng:

```bash
cargo fmt --all -- --check 2>&1 | python -c "
import sys, re, subprocess, os
root = os.getcwd().replace(chr(92), '/') + '/'
def norm(p):
    p = p.replace(chr(92), '/')
    for pre in ('//?/', '//'):
        if p.startswith(pre): p = p[len(pre):]; break
    return p[len(root):] if p.startswith(root) else p
f = {norm(re.match(r'Diff in (.+):\d+:\s*$', l.strip()).group(1))
     for l in sys.stdin if l.strip().startswith('Diff in ')}
d = {norm(l[3:].strip()) for l in subprocess.run(
     ['git', 'status', '--porcelain'], capture_output=True, text=True).stdout.splitlines()}
print('fmt-failing =', len(f), '| also in worktree =', len(f & d), '| clean at HEAD =', len(f - d))
"
# -> fmt-failing = 89 | also in worktree = 12 | clean at HEAD = 77
```

Bản nháp trước ghi **104 file lệch**. Sai — 89 mới là số đo được. **77** thì
trùng khớp, nhưng là con số khác: nó đếm từ *giao của hai tập*, không phải từ
*89 trừ 12*.

Kiểm là vi phạm thật, không phải CRLF: `agent/evolution/wind-evolution/
src/candidates.rs:424` là một dòng dài hơn 100 ký tự mà rustfmt muốn bẻ.

**Vì vậy các commit tính năng ở đây không chạy `cargo fmt`.** Lý do: `cargo fmt`
sẽ viết lại cả những đoạn lệch có sẵn trong file đó, trộn việc trang sức vào
commit có ý nghĩa khác — đúng thứ quy ước "mỗi commit một ý nghĩa đơn lệ" cấm.
Cách đúng: **một commit riêng `style: cargo fmt` ở cuối chuỗi**. Đó là `593f0f7`,
82 file, +1448/−724.

Dùng `rustfmt --edition 2021 <file>` trên từng file, **không** dùng
`cargo fmt -p <crate>`: lệnh sau format cả crate, và một lần chạy trước đó nó
đã viết lại 11 file trong đó 9 file ngoài phạm vi. Còn `rustfmt <file>` thì
đúng một file và không đụng gì khác — cũng là lý do nó không cần `git checkout --`
để hoàn tác, vốn là thao tác bị bộ phân loại quyền từ chối trên các file WIP.

**Tiêu chí chọn file — không phải "file nào fail fmt" mà là "file nào chỉ khác
fmt".** Với mỗi file, lấy blob `HEAD`, chạy `rustfmt` trên bản sao, so byte-for-byte
với working copy (bỏ qua CRLF). Khớp thì diff của file đó *là* rustfmt, không
còn gì khác, nên commit vào được. Từ 83 file ứng viên còn lại:

| Nhóm | Số | Xử lý |
|---|---|---|
| `HEAD` + rustfmt, không gì khác | **82** | commit `593f0f7` |
| JSON, không phải Rust — `evidence/g00/contracts/run.json` | 1 | để lại, xem §13.6 |
| WIP delegation của người dùng | 16 | để lại, không đụng |

Bộ lọc này tự kiểm chứng: một file WIP *không thể* lọt vào nhóm 82, vì WIP của
người dùng làm working copy khác `HEAD` + rustfmt. Vì vậy
`runtime/wind-runtime/src/delegation/{cancel,error,query,tree}.rs` — cũng là
delegation, cũng trong worktree — vẫn được commit: chúng chưa từng có WIP, chỉ
lệch fmt ngay từ `HEAD`.

**Bộ lọc này nói dối hai lần trước khi nói thật, và cả hai lần đều theo cùng một
kiểu.** Lần một: tôi nuốt mất `returncode` của `rustfmt`, nên 15 file bị dán nhãn
"có thay đổi thật" trong khi thực ra `rustfmt` **chưa chạy được** trên bản sao —
15 file đó khai báo `mod con;`, mà bản sao nằm trong `%TEMP%` không có file con.
Lần hai: dựng stub cho `mod con;` rồi vẫn còn 1 file fail, vì
`runtime/wind-runtime/src/composition/integrations.rs` dùng
`#[path = "integrations_tests.rs"] mod tests;` — tên file thật, không phải
`tests.rs`. Cả 15 file đó hoá ra chỉ khác fmt. Kết luận: một bước đo mà nuốt
`returncode` không phải là bước đo, nó chỉ là một so sánh byte im lặng.

**Sai: "loại 11 file delegation thì cổng fmt xanh".** Đo lại sau `593f0f7`:

```text
cổng fmt còn lại: 8 file, tất cả đều là WIP delegation
    runtime/wind-runtime/src/delegation/core.rs
    runtime/wind-runtime/src/delegation/join_pump.rs
    runtime/wind-runtime/src/delegation/join_turn.rs
    runtime/wind-runtime/src/delegation/mod.rs
    runtime/wind-runtime/src/delegation/plan.rs
    runtime/wind-runtime/src/delegation/runtime.rs
    runtime/wind-runtime/src/delegation/worker.rs
    runtime/wind-runtime/tests/delegation_join_production.rs
```

Loại khỏi lệnh format ≠ cổng xanh. `cargo fmt --check` đọc **working tree**,
và 8 file đó vẫn còn trong working tree, chưa format. Cổng chỉ xanh khi WIP
được commit — tức khi `5275752` và `2280c23` hoàn tất. Trong lúc đó cổng fmt đỏ
là **đúng**: nó đang báo đúng trạng thái thật. 89 → 8, và 8 file còn lại không
phải việc của commit này.

**Một lỗi của tôi, ghi lại để không lặp lại:** `agent/wind-agent/src/join/
parent.rs` là WIP delegation, tôi in ra bảng `SKIP` cho nó nhưng danh sách 80 file
thật đưa vào `rustfmt` lại chứa nó — mtime của file nằm cùng batch với
`aggregate.rs`/`arbitration.rs`/`verdict.rs`. Tôi loại ở màn hình, không loại ở
file. `rustfmt` không đổi ngữ nghĩa và nội dung WIP còn nguyên, nhưng file đó
giờ mang thêm diff fmt — **không** nằm trong `593f0f7`, và nó cần được nói ra
thay vì giấu.

Cùng kiểu lý do đó: `git status` còn hiện `f_list.txt` (rỗng, untracked) và
`benchmark_runs/harness/wind_harbor/`.

### 13.5 Hai tàn dự còn lại

`f_list.txt` — **0 byte**, untracked, không bị ignore. Không commit. Một lần
`rm -f` trước đó bị bộ phân loại quyền **từ chối**, và tôi **không** đi vòng qua
bằng công cụ, interpreter hay encoding khác — nên nó vẫn nằm đó cho tới khi bạn
xóa hoặc duyệt. Ghi ra đây để nó không biến thành bí mật của tôi.

`benchmark_runs/harness/wind_harbor/` — adapter Harbor cho terminal-bench
(`wind_agent.py` 44 KB, `__init__.py`, một `.bak`, và `__pycache__`). Đi kèm
nhóm harness ở N13, vì các script `probe_*`/`build_*` chạy qua nó; commit
script mà thiếu adapter thì không chạy được. Cơ sở để coi là *nên* track: các
quy tắc un-ignore ở `.gitignore:53,55` là cố ý, và comment ngay trên chúng
(`:45-47`) ghi rõ lý do sửa. `.bak` và `__pycache__/` bị chính các quy tắc đó
chặn nên không đi theo.

### 13.6 P0.3: 24 file harness untracked — kết quả rà từng file

Rà bằng workflow, **mỗi file một agent**, trên 5 trục: đọc credential nào, có
literal secret không, có đường dẫn tuyệt đối của máy không, có hằng số timeout
vô lý không, và — câu hỏi quyết định — **file này còn mang thông tin gì không**.

| Phán quyết | Số | Nghĩa là |
|---|---|---|
| `track` | 6 | commit nguyên trạng |
| `track-with-fix` | 9 | có giá trị thật, nhưng cần sửa trước |
| `do-not-track` | 9 | không track |

**Không file nào có literal secret**: `literal_secret_length = 0` trên cả 24.
Đây là kết luận quan trọng nhất của lần rà, vì nó biện minh cho việc cứ tiếp tục
làm việc với nhóm này thay vì dừng lại.

Hai nhóm cần lưu ý vì chúng **không** có bí mật nhưng vẫn là rủi ro thật:

- **7 file đọc credential** (`reads_credentials = true`): `wind_agent.py`,
  `probe_openrouter_isolate.py`, `run_p42_free_model.ps1`, và 4 probe của nhóm
  `do-not-track`. Chúng đọc *tên* biến rồi để giá trị đi qua, không chép giá trị
  vào file. Nhưng 6 file trong số đó lại trỏ tới **`KIRA_API_KEY`** — tên đã
  chết — thay vì `KIRAAI_API_KEY`.
- **6 file có kết luận hardcode thay vì tính** (`hardcoded_timeouts_or_absurd_numbers`).
  Nguy hiểm nhất là `build_campaign_html.py`: các mục 1, 6, 8 của báo cáo HTML
  là **chuỗi đóng băng** về một campaign bị gián đoạn — kể cả "33 task chưa
  khởi động" và "28/49 task lỗi vì độ trễ". Vì `run_dir` là tham số, trỏ script
  này vào run khác vẫn ra báo cáo khẳng định campaign đó bị gián đoạn. Commit
  một script baseline báo cáo sai trên dữ liệu khác tệ hơn không có script.

Về `do-not-track`, lý do chung không phải bảo mật mà là **tái lập được**: chúng
hoặc encode kết luận của một lần chạy, hoặc đã bị script khác thay thế, hoặc
đọc credential cho một phép đo đã có script track sẵn làm.

**Một phát hiện đáng giá hơn cả lần rà: `run_bench.ps1:32` mặc định tên env
chết.** Nó vẫn là `KIRA_API_KEY`, trong khi `probe_kira_models.py:37`,
`probe_both_keys.py:29` và mọi dòng `cred-check` trong plan đều dùng
`KIRAAI_API_KEY`. Nghĩa là mọi lần chạy sau khi credential đổi đều phải tay
truyền `-CredentialEnv` để khỏi 401 — plan ghi đúng điều đó ở dòng 1711, tức
tín hiệu đã có từ lâu mà chưa ai sửa chỗ nó phát sinh. Đây là **file đã
tracked**, nên nó không thuộc N13, và nó là bug thật chứ không phải tàn dự.
Sửa tại nguồn: đổi mặc định sang `KIRAAI_API_KEY`, kèm comment nói rõ tên cũ
và vì sao. Tiếp theo đó, hai dòng `$keyCandidates` có thêm chú thích cảnh báo
rằng **key file** mới là thứ đã bị thu hồi (đo được 401), nên lần chạy rơi
xuống nhánh đó sẽ chết ở provider chứ không chết ở preflight.

Bài học về cách rà: đây là lần thứ hai trong phiên này một sub-agent trả lời
đúng *kết luận* bằng *lý do sai* — nó quy `run_bench.ps1` là file untracked thuộc
nhóm rà, trong khi nó đã tracked từ trước. Đã mở file đọc lại trước khi ghi vào
đây.

### 13.7 0/12 của `qwenfree12` là số thật — và không được dùng làm cổng

§17.7 đã ghi kết quả: 0/12 giải, `mean = 0,0`, so với baseline trả phí 2/12. Mục
này không lặp lại con số đó; nó trả lời hai câu hỏi mà §17.7 chưa trả lời.

**Câu 1: 0 ấy là 0 thật hay 0 rỗng?** Một reward 0 cũng sinh ra khi agent chưa
từng chạy, và hai thứ đó gộp vào cùng một số. Đọc `model_requests` trong `wind.db`
của từng trial:

| Run | Có reward 0 | Trong đó có request `COMPLETED` | Output token |
|---|---|---|---|
| `qwenfree12-c1-20260930` | 12 | 11 | 290–19 327 |
| `qwenfree12-r1-20260930` | 10 | 9 | 87–705 |

Hai trial là **0 rỗng**, và phải nói ra thay vì gộp vào mẫu số: `dna-assembly` của
`c1` và `merge-diff-arc-agi-task` của `r1`, mỗi cái 4 request, **0 `COMPLETED`**,
0 token. Cộng lại: **20 trial có việc thật và ăn 0**; 4 trial còn lại không có bằng
chứng gì. Riêng `caffe-cifar-10` của `c1` đốt 27 request và 19 327 token rồi vẫn
0.0 — nên đây không phải model không được gọi.

`r1` có 12 trial nhưng chỉ **10** reward: `torch-tensor-parallelism` và
`torch-pipeline-parallelism` chết ở `VerifierTimeoutError`, tức **không có
reward**, khác hẳn reward 0. Đọc `result.json` mà không đọc `exception_stats` sẽ
đếm sai mẫu số.

**Câu 2: 0/12 có nghĩa là harness hỏng không?** Không, và đây là phép kiểm soát:
cùng 12 task, cùng harness, cùng dataset `ref`, chỉ đổi model.

| Model | Reward | Ngoại lệ |
|---|---|---|
| `mimo-v2.6-flash` | **0.1667** (2/12: `regex-log`, `torch-tensor-parallelism`) | 1 `VerifierTimeoutError` + 1 `AgentTimeoutError` |
| `qwen3.8-flash-next-free` | **0.0** (0/12, cả `r1` lẫn `c1`) | 2 `VerifierTimeoutError` |

Trùng khớp đã kiểm chứng, không phải giống tên: cả hai `config.json` cùng trỏ
`terminal-bench/terminal-bench-2-1` với `ref`
`sha256:7d7bdc1bcedad549fc1140404bd4dc45e5fd0ea7c4186773687d177ad3a0699a`, và 12
tên task trùng khớp tuyệt đối — union = 12, không task nào chỉ có ở một run. Nên
harness **có** khả năng chấm điểm trên đúng bộ task này; model free thì không.

**Hệ quả dùng được:** model free không phải là biến thể rẻ hơn của `mimo`, nó là
0. Đặt một cổng chất lượng lên nó là cổng xanh vì lý do sai. Trần đo được hiện tại
là 2/12 trên 12 task này, và đó là **trần của harness** chứ không phải trần của
agent.

Điểm oracle có thật và nằm trong repo —
`benchmark_runs/harness/harbor-jobs/tb21-oracle-smoke/result.json`, `mean = 1.0`,
5 trial. Nhưng nó chạy bộ task khác, nên nó chứng minh "verifier chấm được", không
chứng minh gì về 12 task ở trên.

### 13.8 Campaign `mimo12-router-20260930`: ví cạn giữa chừng, và một giả thuyết đã bị bác

Mục này ghi kết quả campaign router chạy ngày 2026-09-30 (`job_name =
mimo12-router-20260930`, 12 task, `mimo-v2.6-flash`, `WIND_HARBOR_ROUTER=1`) và
**ba lần rút lại** trong quá trình đọc nó. Số liệu dưới đây lấy từ
`model_requests` trong `wind.db` của từng trial, không lấy từ `result.json` —
lý do ở §13.7 đã nêu, ở đây nó tái diễn nặng hơn.

**Ví hết tiền, và nó xảy ra giữa campaign.** Sai lệch đầu tiên của tôi là coi
12 reward 0.0 là kết quả của agent. Thực tế `error_message_safe` ghi:

```
every credential spent its per-key attempt budget for mimo-v2.6-flash; last failure: Insufficient VND wallet balance (0 VND remaining). Please top up your wallet at https://kiraai.vn to continue.
```

Bản nháp của đoạn này trước đây chỉ trích câu giữa và gọi đó là "thông điệp nguyên
văn" — **sai**. Câu giữa có thật trong DB, nhưng nó không phải toàn bộ thông điệp;
vỏ bọc `every credential spent its per-key attempt budget…` mới là phần mà **mọi**
lỗi của campaign đều chia sẻ, và bỏ nó đi thì đọc như thể hết tiền là nguyên nhân
duy nhất.

Có **hai** thông điệp ví khác nhau, ở hai thời điểm khác nhau:

| Thông điệp | Lần đầu trong campaign |
|---|---|
| `Your wallet balance is below 5,000 VND. Only 1 active request is allowed at a time.` | 16:07:44 (`regex-log__zrwYNGx`) |
| `Insufficient VND wallet balance (0 VND remaining).` | 16:08:44 (`regex-log__zrwYNGx`) |

**Mốc cạn ví là 16:08:44**, không phải 16:10:52 như tôi đã ghi. 16:10:52 chỉ là
mốc đầu tiên của riêng trial `path-tracing__pEJ74FZ` — tôi lấy timestamp của một
trial rồi dùng làm mốc toàn campaign, tức biến sự kiện của một trial thành phép
đo chung. Trước mốc đúng, thất bại là `300s-VIS` và `OVERALL` (cổng phía
WindAgent); từ mốc đó, mọi trial mở mới đều hỏng ngay request đầu tiên vì ví.

Nhãn `TIMEOUT` / `QUOTA` mà tôi từng viết ở đây **không tồn tại trong dữ liệu** —
đó là hai nhãn tôi tự đặt. `state` trong `model_requests` chỉ có `COMPLETED` /
`FAILED`; nguyên nhân thì nằm trong `error_message_safe`, không có trường nào tên
`TIMEOUT` hay `QUOTA`.

Hệ quả trực tiếp: **4 trial có reward 0.0 nhưng agent chưa từng chạy được một
request nào** (`caffe-cifar-10`, `circuit-fibsqrt`,
`llm-inference-batching-scheduler`, `merge-diff-arc-agi-task` — mỗi cái 4
request, 0 `COMPLETED`, cả 4 đều hỏng vì ví). Tách ra:

| Nhóm | Số trial | Reward | Có bằng chứng không |
|---|---|---|---|
| Chạy trước khi ví cạn | 6 | 0.0 (5) + 1 `VerifierTimeoutError` | có |
| Chạy sau khi ví cạn | 4 | 0.0 | **không** — 0 `COMPLETED` |
| Bị ví cạn giữa chừng | 2 | 0.0 | một phần |

Chỉ 6 trial đầu mới đưa vào mẫu số được. Campaign đạt **0/6**, baseline
`mimo12-r1-20260930` đạt **2/12** (`regex-log`, `torch-tensor-parallelism`),
`mean = 0,1818` trên 11 trial có reward.

**Rút lại 1 — tôi tưởng router giết request ở 300 s.** Tôi thấy 6 trial chết với
đúng chữ ký `router first_visible_output_timeout` sau đúng 300 s, còn baseline
không có lần nào, nên kết luận đây là hồi quy do router. **Sai.** Cả ba
người phản biện độc lập trong workflow đều bác, và tôi tự kiểm lại bằng mắt:

| Route | Cổng first-token | Đọc cờ nào |
|---|---|---|
| in_process | `attempt.rs:269` | `!assembler.saw_visible_output()` |
| router | `timeout.rs:372-375` trong `evaluate()` | `is_visible_output_event(event)` |

Hai dòng này không đổi chỗ. `timeout.rs:300` là chỗ **đọc** cờ trong `observe()`,
không phải cổng — `evaluate()` mới bắt đầu ở `timeout.rs:349`, và cổng là arm trả
`TimeoutKind::FirstVisibleOutputTimeout` ở `:372-375`. Bản đầu của tôi trích
`:300` cho cột "cổng first-token", tức trích nhầm loại tham chiếu: đúng dòng, sai
vai trò.

Cả hai đều **cố ý** không tính `ReasoningDelta`. `assembler.rs:242-244` cho thấy
`ReasoningDelta` chỉ set `saw_activity`, không set `saw_visible_output`; comment ở
`attempt.rs:258-267` giải thích đây là quyết định có chủ đích ("armed off
`saw_activity` ... this branch was dead code for every reasoning model"), và
`wind_agent.py:378-388` nói rõ hai route được giữ **tương đương có chủ ý**. Đây là
hành vi đúng, không phải hồi quy. Tôi đã dựng cả một luận điểm lên một chi tiết
đúng (`is_visible_output_event` loại `ReasoningDelta`) — đúng cái bẫy trích dẫn
cũ đã ghi ở §13.3.

**Rút lại 2 — cơ chế chết là của cả hai bên, không riêng router.** Đối chiếu
`torch-pipeline-parallelism` (task sạch nhất: không ví, không ngoại lệ):

| Run | Request | Tổng giây | Trung bình/request | Có chết 300 s không |
|---|---|---|---|---|
| baseline | 54 | 698 | 12,9 s | có (1 lần 302 s) |
| campaign | 26 | 564 | 21,7 s | có (1 lần 300 s) |

Cả hai đều chết ~300 s và ~150 s. Tổng ngân sách thời gian mỗi trial gần như
bằng nhau (~1 382 s); khác biệt là baseline tiêu nó bằng **nhiều request ngắn**,
campaign bằng **ít request chết**. Trung bình request của campaign chậm hơn 68%.

**Rút lại 3 — trần 60 s của model free là thật, nhưng tôi từng trích nó không có
nguồn.** Câu "free model có trần 60 s phía provider" nằm trong ghi chú của tôi
và được ghi là đến từ comment trong `wind_agent.py` — `grep` không tìm thấy ở
đó. Đo lại từ đầu, ba nguồn độc lập cùng kết luận:

1. Ép một lần sinh dài (`max_tokens=4000`): **HTTP 504 đúng 60,1 s**.
2. Stream ngắn 4 lần: **4/4 thành công**, `first_event` 4,5–15,8 s.
3. Trong chính run free: 5/5 lỗi đều là `provider returned HTTP 504`; trial
   `regex-log` có **11 lỗi 504 / 2 `Succeeded`**.

Điểm đáng ghi: router DB sống của trial free cho thấy event stream **không có
`text_delta` lẫn `reasoning_delta`** — chỉ `tool_call_*`. Nên model free không
bao giờ dính cổng 300 s, nhưng nó cũng không sinh text. Nguồn của dữ liệu này là
`router.db` **bên trong container** (`docker cp` ra), không phải artifact trial —
`router.db` không được giữ lại trong thư mục trial, và `wind-router.log` rỗng.

**Kết luận dùng được.** 0/6 của campaign router không chứng minh gì về chất
lượng router, vì 6 trial sạch đều chết vì lý do mà baseline cũng gặp. Nó chứng
minh đúng một điều: **với `mimo-v2.6-flash` ở 60–120 s TTFT, ngân sách turn không
đủ cho một turn nhiều bước** — đó là giới hạn của model, không phải của router.
Và phép so sánh còn bị ví cạn cắt ngang, nên lần chạy lại phải kiểm tra số dư
trước, không phải sau.

### 13.9 Hai lỗi cấu hình mà quá trình xác minh phát hiện

Không phải kết quả benchmark, nhưng phải ghi vì cùng nằm trong
`wind_agent.py` và cùng quanh câu chuyện 300 s.

**(a) `max_request_duration_ms` có hai nguồn, hôm nay chỉ còn trùng tên.** Tôi tự
đọc lại thay vì tin báo cáo của sub-agent, và xác nhận:

| Nơi | Cách viết | Trỏ tới |
|---|---|---|
| `wind_agent.py:304` (in_process) | `max_request_duration_ms = 360000` — **literal** | không có gì |
| `wind_agent.py:453` (router) | `"{attempt_timeout_ms}"` | `ATTEMPT_TIMEOUT_MS` (`:166` = 360000) |

Hai giá trị bằng nhau nên route nào cũng đang chạy đúng. Nhưng sửa
`ATTEMPT_TIMEOUT_MS` chỉ khiến **router** đổi theo; in_process âm thầm giữ 360000.
Comment ở `:296-303` giải thích kỹ vì sao cap phải nằm trên deadline
(`min`, xem `wind-model gateway.stream`) — đúng lý do, nhưng ràng buộc đó không
được *thực thi* bằng code, chỉ bằng việc hai số tình cờ bằng nhau. Đây là phép
A/B đã lỡ bị bỏ sót, không phải hồi quy đang xảy ra. Sửa: bind cả dòng 304 vào
`attempt_timeout_ms` như dòng 453.

**(b) Model free không chỉ trần 60 s, nó còn bị throttle.** Trong run free,
`caffe-cifar-10__kfT7qc4` chết vì `ApiRateLimitError` và log ghi rõ
`Not retrying trial because the maximum number of retries has been reached`
(`n_retries: 2`). Nghĩa là tầng free bị giới hạn theo *tần suất* nữa, không chỉ
theo *độ dài*. Hai giới hạn độc lập cùng phá một trial. Hệ quả cho kế hoạch:
model free không thể là "phương án dự phòng rẻ" cho campaign chính — nó làm
mẫu số nhỏ hơn, chậm hơn, và thiếu ổn định hơn, đúng ba điều cần để so sánh.

### 13.10 Run free `mimo5-free-20260930`: 0/5, và đây là số 0 thật

Xong lúc `2026-10-01T00:23:22`, 5/5 trial, 4 lần retry.

| Trial | reward | COMPLETED | FAILED |
|---|---|---|---|
| `caffe-cifar-10` | 0.0 | 12 | 3 |
| `circuit-fibsqrt` | 0.0 | 1 | 3 |
| `llm-inference-batching-scheduler` | 0.0 | 4 | 3 |
| `merge-diff-arc-agi-task` | 0.0 | 6 | 1 |
| `regex-log` | 0.0 | 4 | 5 |

**Cả 5 đều có request `COMPLETED`.** Không trial nào rơi vào nhóm số 0 rỗng. Đây
là khác biệt then chốt với campaign router: ở đó 0 rơi vì ví cạn và agent
chưa chạy; ở đây 0 là agent chạy được rồi vẫn không giải được. Ba con số 0 của
phiên này trông giống nhau và **không cùng nghĩa**:

| Run | 0 | Vì sao |
|---|---|---|
| `qwenfree12` | 0/12 | model free trả lời rỗng (mục 13.7) |
| `mimo12-router` | 0/12 | 4 trial rỗng vì ví cạn, 6 trial chết ở cổng 300 s mà baseline cũng gặp |
| `mimo5-free` | 0/5 | model chạy thật, không đủ giỏi |

Run free là phép so sánh **sạch duy nhất** trong ba run: không ví, không nghi vấn
route, không suy diễn. Chỉ còn đúng một câu hỏi còn giá trị hỏi — model đủ giỏi
hay không — và câu trả lời cho năm task này là: không.

Một chi tiết đáng lưu vì ngược với trực giác: `caffe-cifar-10` có **12 request
hoàn tất, nhiều nhất mọi trial đã chạy**, vượt xa baseline `mimo-v2.6-flash`
(cao nhất 52 nhưng phần lớn rơi vào `OVERALL`). Trần 60 s khiến request chết
nhanh thay vì nuốt ngân sách turn, nên model free làm được **nhiều turn hơn trong
cùng khung thời gian** — nhanh hơn chứ không chậm hơn. Cái nó không làm được là
giải task. Nên `"rẻ và nhanh"` ở đây chỉ đúng nửa đầu.

**Sửa được từ lượt rà này:** `max_request_duration_ms` (mục 13.9a) nên bind cả
dòng 304 vào `attempt_timeout_ms`. Chưa sửa vì nó nằm trong `wind_agent.py` — file
harness chưa track — cùng hàng với 24 file của P0.3.

**Báo cáo đầy đủ:** `benchmark_runs/terminal_bench_2_1/cred_check/router_report.html`,
sinh bởi `benchmark_runs/harness/build_router_report.py`.

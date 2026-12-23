# Fast-worker benchmark (LiveCodeBench v6 and IFBench)

Plan: `docs/roadmap/fast-worker.html`. The bare arm is one call per problem, no tools, against
`recursive/flint-v1.1:free`; the WindAgent arm writes the same result files under another branch.

## Data (`FW_HOME`, default `D:/data/fast-worker`)

- `data/lcb_test6.jsonl` (175 problems), `ifbench-src/` (AllenAI IFBench checkout).
- `runs/<branch>/<set>/<id>.json`: one result per problem, written atomically. `status: "infra"`
  (429, 5xx, daily quota, lost connection) is not a model failure and is run again.
- `grades/<branch>/<set>/<id>.json`: IFBench grading output. Delete a branch's grade files to re-grade.
- `grades-lcb-<grader id>/<branch>/<set>/<id>.json`: LiveCodeBench grading output. The id covers
  `lcb.py`, `sandbox.py`, `child.py`, the grading python and those packages, so a changed grader starts a
  new directory (`grader.json` in it says which) and older grades are left alone.
- `venv/` holds the IFBench dependencies; run the tool with that interpreter. `FW_PYTHON`
  overrides the interpreter that executes LiveCodeBench solutions. It needs the packages of the
  worker's python (`numpy==2.5.4 networkx==3.7` in the venv, `lcb.PACKAGES`); other third-party
  imports fail as `missing_module`.
  A solution may print up to 64 MiB.

## Commands

```powershell
$py = "D:\data\fast-worker\venv\Scripts\python.exe"
& $py -I -u tools/bench/fastworker/fw.py run --probe      # bare arm; safe to re-run
& $py -I tools/bench/fastworker/fw.py grade               # --branch bare [windagent]
& $py -I tools/bench/fastworker/fw.py report --branch bare windagent
& $py -I tools/bench/fastworker/test_fastworker.py        # grader tests, no model calls
```

The run stops when fewer than 20 free requests are left today. Temperature is not sent (a
WindAgent session without `WINDAGENT_TEMPERATURE` sends none either), `max_tokens` is 32768, a
call is cut after 15 minutes of silence or 45 minutes in total.

## WindAgent arm

```powershell
$env:CARGO_BUILD_JOBS = "6"
cargo test -p windagent-runtime-host --test bench_fastworker        # mock model; also builds the runner
& $py -I -u tools/bench/fastworker/fw.py agent --branch windagent-v1 --binary <bench_fastworker-*.exe>
& $py -I tools/bench/fastworker/fw.py grade --branch windagent-v1 --data dev --parallel 2
```

- One branch name per configuration. `runs/<branch>/config-<data>.json` pins the binary digest,
  commit, `crates/` diff and limits; a different configuration is refused, so cached grades are
  never reused across configurations.
- `--data dev` (default for `agent`) or `test`. Dev sets are named `<set>-dev` and live in
  `data/dev/<set>-dev.jsonl`; `devset.py` builds the LiveCodeBench one from `test5.jsonl`.
- `ifb_dev.py` builds `ifb-dev`: 40 prompts of our own with 36 IFEvalG constraint types (the ones
  IFBench does not ask in nearly the same words; the list is in the file). Grading needs the three
  reviewed checker files in `data/dev/src/IFEvalG/`; they are loaded only when their hashes match,
  with network and pickle blocked, and `punkt_tab` instead of the pickled tokenizer. Scores on this
  set are for tuning only and are not IFBench scores.
- The host only talks to `proxy.py` on loopback, which holds the key, refuses any other model and
  counts every call (`calls`, the number charged against the daily quota). A failed turn whose
  last call was a 429/5xx/lost connection is `infra`; a failed or timed-out turn otherwise is a
  model result.
- Only `delete` and `bash_job_only` permission requests are allowed; web tools are off, commands get
  a dead HTTP proxy and an environment without secret-named variables. This is not an OS sandbox:
  `tainted` lists runs whose session log mentions benchmark files. `report` withholds the score and
  the paired comparison until each of them is read and listed with `--accept-tainted <id...>`.
- `runs/<branch>/<set>/<id>.out/` keeps the session logs and runner output.

## Grading

LiveCodeBench follows the reference prompt, code extraction and output comparison, with 6 s per
test. Generated code runs under `python -I` in a Job Object (1 GB, whole tree killed, 10 MB of
stdout) with an empty working directory and no secrets in the environment. The sandbox does not
block file or network access. IFBench uses `evaluation_lib.py` unmodified; loose prompt-level
accuracy is the main score.

## Chạy qua worker thật (`agent --worker`)

```
python -I fw.py agent --worker --branch windagent-worker-v1 --binary <bench_fastworker.exe>
```

Phiên chính là coordinator ở chế độ Điều phối, nhưng các lượt của nó do proxy trả sẵn (`orch_plan`, rồi `orch_start` với loại `code` cho LiveCodeBench, `docs` cho IFBench), giống nhau cho mọi bài cùng loại, không tốn lượt model. Worker là worker thật: preamble, tool, ngân sách và approval của nó. IFBench thêm đúng một câu yêu cầu ghi câu trả lời vào `answer.md`; không có tệp thì lấy tin nhắn cuối.

**Người duyệt là harness, không phải coordinator.** Yêu cầu của worker được trả lời bằng `approvals/decide` (đường của người dùng), chỉ cho `delete` và `bash_job_only`, mọi loại khác bị từ chối. Vì vậy không có judge G7 và lượt coordinator nào tham gia. Mỗi lần duyệt, worker đã bị dừng và phải chạy lại: kết quả từng bài ghi `approvals` và `resumed_turns`.

## Bản đo và ghim mã

`python -I fw.py build` dựng bản đo vào `<FW_HOME>\bench-target` (riêng, nên build trong worktree không thay được nó) và in đường dẫn để truyền cho `agent --binary`. Cả `build` lẫn `agent` từ chối chạy khi `crates`, `Cargo.toml` hoặc `Cargo.lock` có thay đổi chưa commit.

Mã sản phẩm nằm trong `windagent-runtime-host.exe`, không nằm trong binary test, nên `config-<data>.json` ghim hash của cả hai (`binary_sha256`, `host_sha256`). Hai hash được kiểm trước và sau mỗi bài; khác thì dừng cả lượt, không ghi kết quả bài đó.

Worker loại `code` chạy với isolation `worktree`: thư mục bài là repo git có một commit đầu, thay đổi của worker được gộp về đó khi dispatch kết thúc (xong, thất bại, hoặc bị harness dừng vì hết giờ), rồi mới đọc `solution.py`. Chỉ khi gộp lỗi, `solution.py` mới được lấy từ worktree còn lại; kết quả từng bài ghi `solution_source` (`workspace` hoặc `leftover_worktree`). Loại `docs` dùng chung thư mục. Số lần duyệt ghi ở `approvals`.

Trần thời gian của worker (`background.per_run_timeout_secs`, mặc định sản phẩm 1.800 s) được bộ đo đặt bằng `--timeout` và ghi vào cấu hình. Harness chờ lâu hơn trần đó 120 s nên trần worker là giới hạn thật. Lý do kết thúc dispatch ghi ở `dispatch_error` (hết giờ bắt đầu bằng `timeout:`). Trần `per_run_max_turns` (60 lượt gọi model) và `per_run_max_tokens` (2 triệu, vào cộng ra) giữ mặc định.

Look around (tác vụ nền của host, mặc định bật) bị tắt trong bộ đo. Mỗi kết quả worker có `non_worker_requests`: số request lên model không mang lời mở đầu của task đã giao; giá trị đúng là 0 (lượt tóm tắt khi nén ngữ cảnh, nếu có, cũng được đếm vào đây nếu không mang lời mở đầu).

`solution_check_calls` (bài LCB): số lần model gọi công cụ `solution_check`, hoặc chạy `run_command` với lệnh bắt đầu bằng `solution_check`.

Phân loại ở chế độ worker (cố định trước khi đo, không xét đã có lời giải hay chưa): `infra` khi dispatch không completed và nhà cung cấp làm nó kết thúc (lời gọi cuối gặp 429, 5xx, mất kết nối, hoặc hết quota; khi hết giờ thì mọi lời gọi từ câu trả lời cuối đều như vậy). Hết giờ, trần lượt gọi, trần token, lời gọi bị host hủy là kết quả của model. Bài `infra` chạy lại từ đầu; `infra_runs` đếm số lần, `infra_calls` và `infra_recovered` đếm lời gọi mất và số lần gọi lại được.

Worker hỏi bằng `orch_ask` được bộ đo trả lời qua `orch/message.reply` bằng một câu cố định cho mọi bài (ghi trong cấu hình, `orch_answer`); số câu hỏi ghi ở `questions`.


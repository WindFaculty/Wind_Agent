# `evaluation/bench/` — benchmark harness tối thiểu

Đo baseline cho WindAgent mà **không tự dối mình**. Harness nằm ở đây vì nó
đóng nốt P1.1 của [roadmap V2 §Phase 1](../../docs/roadmap/WIND_AGENT_V2.md):
`evaluation/tasks/` có **33** `task.toml` + **33** `oracle.json`, và
`load_tasks()` (`run_bench.py:252`) nạp cả 33.

> **Có trong CI.** Job `ci-bench` (`.github/workflows/ci.yml:248`) chạy harness
> trên `windows-latest`, `continue-on-error: true` — **báo cáo, không chặn PR**.
> Job không truyền `--agent-cmd`, nên cột agent không chạy trong CI; đó là chủ ý,
> vì CI không được có credential provider.

---

## 1. Chạy

```text
python evaluation\bench\run_bench.py
python evaluation\bench\run_bench.py --compare evaluation\bench\baseline.json
```

Yêu cầu: Python ≥ 3.11 (dùng `tomllib` trong stdlib). Không cần thư viện
ngoài. Dùng `.venv\Scripts\python.exe` của repo nếu muốn khớp môi trường.

| Cờ | Tác dụng |
|---|---|
| `--tasks-dir <dir>` | Chỉ định thư mục task khác (mặc định `evaluation/tasks`) |
| `--out <file>` | Ghi baseline JSON (mặc định `evaluation/bench/baseline.json`) |
| `--compare <file>` | So với baseline đã lưu |
| `--agent-cmd <cmd>` | Lệnh ngoài chạy 1 task — **bắt buộc** để chạy được phần agent |
| `--model`, `--provider` | Ghi vào báo cáo |
| `--allow-key-file` | Cho phép fallback đọc key từ file (mặc định tắt) |

---

## 2. Ba stage

### Stage 1 — LOAD

Nạp `<tasks-dir>/*/task.toml` và file oracle mà nó khai. Fail-closed: thiếu
oracle, `schema_version != 1`, TOML hỏng, hay **không task nào** → `exit 2`.
Không có đường nào trả `0` khi nạp rỗng.

Đây chính là phần chưa tồn tại trước đây (P1.1). Nhiệm vụ hiện tại: **33/33 task
load được**.

### Stage 2 — ORACLE SELF-TEST (không cần model, không cần key)

**Đây là con số baseline duy nhất mà harness tự sinh ra được.**

Mỗi task, harness đối chiếu `task.toml` với `oracle.json` của chính nó — hai tài
liệu được viết độc lập. Có hai loại check:

| Loại | Ý nghĩa | Ảnh hưởng |
|---|---|---|
| `gate` | Cặp giá trị có mặt ở **cả hai** tài liệu (vd `apply_count`), đường dẫn fixture có thật, crate resolve được, `task_id` khớp | Quyết định `coherence rate` |
| `advisory` | Verdict mà scenario chờ mà oracle không viết ra ở đâu | Báo cáo, **không** chặn |

Baseline đo được (chạy lại trên máy này, `exit 0`):

```text
gate checks     : 255/255  (0 failed)
advisory checks :  50/50   (0 failed)
coherence rate  : 1.0
tasks coherent  : 33/33
```

4 advisory fail từng được ghi ở đây (`5/9`) **đã hết**: nguyên nhân gốc là ở
`skills`, `task.toml` chờ
`MISSING_TOOL / DEPENDENCY_CYCLE / HASH_MISMATCH / INCOMPATIBLE_VERSION` còn
`oracle.json` chỉ có chúng ở dạng **key** dưới `resolver_errors`, với giá trị là
hình dạng chẩn đoán (`carries_dependency_path`, `carries_subject_hash`,
`carries_required_available`) — hai tài liệu không thống nhất về việc "verdict là
mã lỗi hay là mô tả". Fixture `skills` đã được viết lại cho khớp.

> **Phạm vi đo, nói thẳng:** đây là kiểm tra *coherence của tài liệu*, **không**
> phải pass rate hành vi. Harness không chạy Rust. Xanh ở đây là **tiền đề** để
> tin số agent, không thay thế cho nó. `oracle.scope` trong `baseline.json` tự
> khai đúng điều này.

### Stage 3 — AGENT SUITE (cần provider thật)

Harness **không có HTTP client**. Nó `--agent-cmd` ra một lệnh ngoài; mỗi task
được đưa vào lệnh đó dạng JSON trên stdin, lệnh phải trả về
`{"passed": true|false}` trên stdout. Toàn bộ lưu lượng provider thuộc về lệnh
đó — nhờ vậy "ta đo được model" và "ta đo được đường ống của chính mình" tách
được nhau.

---

## 3. Phần nào cần API key

| Việc | Cần key? |
|---|---|
| Stage 1 LOAD | Không |
| Stage 2 ORACLE self-test | **Không** |
| Stage 3 AGENT suite | **Có** |

Tên biến đúng là **`KIRAAI_API_KEY`**. `KIRA_API_KEY` **không** phải — đó là
tên cũ trước lần đổi credential và mọi run sau đó đều 401. Harness in cảnh báo
nếu thấy biến cũ đang được set, rồi bỏ qua nó.

Fallback đọc key từ **file** mặc định **tắt** (`--allow-key-file` mới bật), vì
file đã đo ra 401 trong khi biến môi trường đo ra 200 trên đúng request đó.

---

## 4. 0 thật vs 0 rỗng

Đây là phần cốt lõi. Ba trạng thái **không được lẫn**:

| Tình huống | `status` | `score` | `provider_calls_made` | exit |
|---|---|---|---|---|
| Không có `--agent-cmd` | `NOT_RUN` | `null` | 0 | 0 |
| Có `--agent-cmd`, thiếu key | `NOT_RUN` | `null` | 0 | 0 |
| Có `--agent-cmd`, lệnh hỏng hết | `NOT_RUN` | `null` | 0 | 0 |
| Có key, provider thật trả về | `RAN` | số thật | > 0 | 0 |
| **Oracle dưới 100%** | `NOT_RUN` | `null` | **0** | **3** |
| **Phủ được một phần task** | `ERRORED` | `null` | 0 < n < N | 0 |

`provider_calls_made` chỉ tăng **sau khi parse được verdict**. Lời gọi chết
không phải là một phép đo; đếm nó sẽ biến "chưa đo được gì" thành `0.0` trông
y hệt một thất bại thật. (Đây là lỗi đã có trong bản đầu tiên của chính file
này, phát hiện bằng stub runner; sửa tại `run_bench.py`, `run_agent_suite`.)

Ba chốt chặn cứng trong code:

- `run_agent_suite` — `provider_calls_made == 0` ⇒ `score = None`, không bao
  giờ là `0.0`.
- `run_agent_suite` — `provider_calls_made < tasks_loaded` ⇒ `score = None` và
  `status = ERRORED`. Tỉ lệ trên số sống sót là **thiên lệch sống sót**, và độ
  lệch tăng khi coverage giảm.
- `selfcheck` — `status == "NOT_RUN"` mà `score` khác `None` ⇒ `HARNESS_SELFCHECK_FAILED`.

### Exit code

| Code | Nghĩa |
|---|---|
| `0` | Chạy được; coherence 1.0; agent chạy thật hoặc `NOT_RUN` hợp lệ |
| `2` | `LOAD_FAILED` — không nạp được / không có task nào |
| `3` | `ORACLE_REGRESSION` — coherence < 1.0, số agent đo sau là vô nghĩa |
| `4` | `AGENT_FAILED` — agent suite chạy rồi lỗi |
| `5` | `HARNESS_SELFCHECK` — bằng chứng của chính lần chạy không đủ |

Không có đường nào trả `0` mà chưa làm gì.

---

## 5. Vì sao đây **không** phải con số `X` của exit gate Phase 1

Roadmap yêu cầu `X` = pass rate trên `N` task, chạy 3 lần lấy median, ghi vào
`BASELINE.json` cấp gốc. **Bước này không sinh ra `X`**, và không nên giả vờ
sinh:

1. **Không đo được hành vi.** Muốn đo hành vi thì phải chạy Rust, tức `cargo`.
   Bước này bị cấm chạy cargo (đang có giữ build lock).
2. **Quần thể khác.** Baseline lịch sử (`oracle 5/5`, `agent 2/10`) đến từ
   terminal-bench 10 task qua `harbor` — **harness đó đã bị xoá** ở commit
   `5229c1a` cùng toàn bộ `benchmark_runs/`. Con số ở đây là 6 fixture trong
   repo. **Hai con số này không so sánh được.** `task_set_digest` tồn tại chính
   là để chặt cái đó lại.
3. **Luật của chính roadmap, áp đúng đơn vị đo.** "n=10 là nhiễu. Không coi 1/10 vs
   2/10 là so sánh được" — nguyên lý đó đúng, nhưng nó viết cho **tỉ lệ theo task**.
   Metric `--compare` so sánh ở đây là `oracle.rate` = *số check đạt / tổng số
   check gate*, tức mẫu số là **check**, không phải task. Sàn phân giải vì thế là
   `1 / 42 ≈ 0.0238` (một check), **không phải** `1/6 ≈ 0.167` như bản cũ đang
   dùng. Lấy nhầm đơn vị làm sàn rộng lên 7 lần: một check gate hỏng (delta
   0.0238) bị nuốt và gắn nhãn `WITHIN_NOISE`, tức một regression oracle thật bị
   báo là nhiễu. `--compare` giờ gắn `WITHIN_NOISE` cho delta **nhỏ hơn** một check
   (so sánh `<`, không phải `<=`) — delta đúng bằng một check là biến động thật,
   không phải nhiễu, nên nó phải lọt ra ngoài.

Phần P1.5 (chốt số `X`) **vẫn mở**, và cần một người chạy được `cargo`.

---

## 6. Bằng chứng harness thật

Không phải "nó chạy được" — dưới đây là những phép thử đã chạy thật.

> **Cột "đã quan sát" của bảng này thuộc thế hệ 6 task / 42 check.** Fixture đã
> lớn lên 33 task / 255 check, nên `6/6`, `42/42` và `±0.0238` **không còn là số
> của baseline hiện tại** — chúng là bằng chứng cho một thời điểm trước đó. Các
> hàng ghi `6 task` hoặc `42` đều đọc theo nghĩa đó. Bảng đo hiện tại nằm ở §2.

| # | Cách thử | Kết quả mong đợi | Đã quan sát (thế hệ 6 task) |
|---|---|---|---|
| 1 | `--agent-cmd` + sentinel, không key | sentinel **không** tồn tại | sentinel vắng; `NOT_RUN`, `score=None` |
| 2 | Set `KIRA_API_KEY` | cảnh báo **đúng 1 lần**, vẫn từ chối | `WARNING: KIRA_API_KEY is set but is NOT the working variable` (một dòng duy nhất) |
| 3 | `--tasks-dir` rỗng | `exit 2` | `LOAD FAILED: no task.toml found … an empty population is not a passing run` |
| 4 | Sửa `apply_count` trong **bản sao** | `exit 3` | `41/42`, coherence `0.9762`, `ORACLE_REGRESSION` |
| 5 | Bản sao sạch đặt ở đường dẫn khác | `exit 0`, 42/42 | chứng minh check không phụ thuộc vị trí |
| 6 | Stub runner local + key giả | `RAN`, score thật | `6 completed / 6 invoked`, `score 0.0` thật |
| 7 | `--agent-cmd` trỏ binary không tồn tại | `NOT_RUN`, **không** phải `0.0` | `0 completed / 6 invoked`, `score=None` |
| 8 | `--compare` bản sao | `WITHIN_NOISE` | `delta +0.0000`, sàn `±0.0238` (một check) |
| 9 | `--compare` quần thể khác (2 task) | `NOT COMPARABLE` | `population differs (6 → 2 tasks)` |
| 10 | `--compare` khi đúng **một check** đổi (41/42 → 42/42) | `IMPROVED`, **không** phải `WITHIN_NOISE` | `delta +0.0238`, sàn `±0.0238` |
| 11 | Chiều ngược lại (42/42 → 41/42) | `REGRESSED` + `exit 3` | `delta -0.0238`, sàn `±0.0238` |
| 12 | Oracle hỏng + canary đếm lần gọi agent | agent **không** chạy | `EXIT=3`, canary **0/33** |
| 13 | Oracle sạch + cùng canary | agent **có** chạy | `EXIT=0`, canary **33/33** |

Hàng 12/13 chứng minh luật chống gian lận #2 nay là **fail-closed thật**: oracle
dưới 100% thì harness không khởi động agent, thay vì chạy hết rồi mới dán nhãn
`ORACLE_REGRESSION`. Chi tiết ở [RUNNER.md §6](RUNNER.md) hàng 14/15.

### 6.1 Ở quần thể hiện tại (33 task)

Các phép thử chống gian lận đã chạy lại trên 33 task. Bảng đầy đủ ở
[RUNNER.md §6](RUNNER.md); hai hàng đáng chú ý nhất:

| Tình huống | `score` | Chứng minh |
|---|---|---|
| 33/33 verdict, tất cả fail | **`0.0`** | 0 **thật** vẫn phải ra |
| 32/33 chết, 1 sống sót fail | **`None`** | 0 **rỗng** không được giả làm 0 thật |

`evaluation/bench/runner/check_agent_contract.py` khẳng định **cả hai** (9/9
xanh). Một chốt cứ từ chối mọi con số cũng qua được hàng thứ nhất — đó là lý do
phải có hàng thứ hai.

### 6.2 Nhãn của runner có sống sót qua biên harness không

Trước hôm nay **không**: `run_agent_suite` chỉ đọc `verdict["passed"]` rồi ghi
đè `score_kind` bằng chuỗi `"pass_rate"` của chính nó, còn
`is_model_measurement` **không tồn tại** trong `run_bench.py`. Một suite cục bộ
tất định vì thế ra khỏi harness mang đúng tên đơn vị mà một số model sẽ mang.
Đã vá; `check_agent_contract.py` khẳng định cả hai trường, và sẽ đỏ nếu vá bị
gỡ. Chi tiết: [RUNNER.md §1](RUNNER.md).

Phép thử 4, 5, 10 và 11 dùng bản sao trong `%TEMP%`; `git status --porcelain
evaluation/tasks/` sau đó rỗng — fixture trong repo không bị đụng.

> **Ghi chú về `Set-Content` trên Windows.** Khi sửa bản sao fixture, đừng dùng
> `Set-Content -Encoding utf8`: PowerShell 5.1 chèn BOM, `tomllib` từ chối file,
> và harness báo `LOAD FAILED … Invalid statement (line 1)` — trông như lỗi
> fixture nhưng thật ra là BOM. Ghi bằng `[System.IO.File]::WriteAllText` với
> `UTF8Encoding($false)`. Harness đã fail-closed đúng cách ở đây, không phải lỗi của
> nó.

Bằng chứng nhúng trong chính `baseline.json`: `run_id`, `started_at` /
`finished_at` UTC, `duration_ms`, `harness.sha256` (hash của chính file
harness — không thể quy số cho ai khác), `git.commit` + `git.dirty`,
`tasks_loaded`, `task_set_digest`, `gate_checks`, `provider_calls_made`.

---

## 7. Điều chưa làm

Số trong mục này là **trạng thái đo được**, không phải danh sách việc còn tồn đọng.
Mục nào hết thì đã bỏ khỏi danh sách.

0. **Lỗ hổng lớn nhất còn lại: harness không chứng minh được runner có đo thật.**
   Đo được trực tiếp: một runner gồm đúng hai dòng —
   `json.dumps({"passed": True, ...})` — cho ra `status = RAN`, **`score = 1.0`**,
   `coverage = 1.0`, `provider_calls_made = 33`, `verdict = MEASURED`,
   `selfcheck_problems = []`, trong **1910 ms**. Một lần chạy thật mất 450–750 s vì
   riêng `p21_acceptance` đã 182 s.
   Chốt `coverage` **không** bắt được: 33/33 verdict đều parse được nên coverage
   đúng 1,0. Đây là giới hạn cấu trúc — harness chỉ kiểm **phép tính** (0 thật vs
   0 rỗng, độ phủ, nhãn), **không** kiểm runner có thật sự làm việc hay không.
   Cách trả lời đúng không phải thêm heuristic vào harness (một sàn thời gian sẽ
   nuốt mất một suite thật nào đó chạy nhanh), mà là **chấm phía host**:
   `agent_runner.py` không để model tự khai `passed` — nó trả về định danh tìm
   được và `grade()` so với fixture mà agent không có đường tới. Với runner dạng
   `--agent-cmd` nói chung, **hãy tin provenance của chính runner** (file evidence
   từng task), không tin `score`.
2. **Chưa đo chất lượng model.** Đây là điều còn mở thật sự, và là khoảng cách
   duy nhất giữa trạng thái hiện tại và mục tiêu ">80%" của bạn. Chưa có provider
   call nào chạy qua harness, nên **chưa có số nào ở đây là số model**.
   `agent_runner.py` (chấm điểm theo oracle, cấm agent đọc `evaluation/`) đã có
   và đã qua `audit_prompt_leakage.py`; nó chỉ thiếu một lần chạy có credential.
   **Lưu ý:** `X` **không** là câu trả lời cho mục tiêu này — nó là pass rate của
   binary test cục bộ, `is_model_measurement: false`.
   *Nói thêm:* mục tiêu ">80%" **không** nằm trong `WIND_AGENT_V2.md` (grep `80` chỉ
   ra hằng timeout). Chỗ duy nhất dưới `docs/` có `≥ 80%` là
   `mvp-acceptance.md:221`, và đó là bộ 20 task coding — **không** phải benchmark
   này. Nên không có "exit gate 80%" nào của roadmap để đánh dấu đạt.
3. **Chưa có bất kỳ lần chạy nào của `ci-bench` được lưu lại.** Job tồn tại và
   là advisory; không có artifact trong repo chứng minh nó đã từng chạy trên
   GitHub Actions. "Job tồn tại" ≠ "job đã chạy xanh".
4. **`--compare` chỉ so `population.tasks_loaded`, không so `task_set_digest`.**
   Digest được ghi và được hiện, nhưng **không bao giờ được dùng làm điều kiện
   so sánh** — hai run cùng 33 `task_id` nhưng fixture đã sửa vẫn được tuyên là
   comparable. Đây là nửa chưa làm của luật chống gian lận #4.
5. **Chưa có máy phân giải nhiễu trên cột agent.** `noise_floor` hiện tính từ
   oracle *gate check* và chỉ áp cho `oracle.rate`; một delta agent 1/10 → 2/10
   chưa bao giờ bị phân loại là nhiễu. Xem luật #5.
6. **Không gắn nhãn `r1`/`c1`.** Hai run hiện không phân biệt được bằng nhãn nào;
   chúng sẽ gộp lặng lẽ. Xem luật #6.
7. **`exit 3` chưa có test nào assert.** Chốt oracle nay fail-closed và đã đo
   bằng canary hai chiều, nhưng bản thân `ci-bench` có `continue-on-error: true`
   nên `exit 3` bị ghi rồi bỏ. Xem P1.3 trong roadmap.
8. **`benchmark_phase1` trong `BASELINE.json` chưa có consumer.** Không script
   nào trong repo đọc khối đó; nó là bản ghi, không phải gate.
9. **`harness.sha256` trong các báo cáo cũ không đáng tin.** Nó từng được tính lúc
   **ghi** báo cáo, không phải lúc nạp module — nên sửa `run_bench.py` giữa lúc
   chạy khiến một run ghi hash của bản mà nó chưa hề chạy. Đã sửa: hash chụp lúc
   import (`run_bench.py` `HARNESS_SHA256`). Các báo cáo cũ hơn bản vá không còn
   dùng được làm provenance.

Đã xong, không còn ở danh sách này: CI job (mục 2 cũ), adapter runner thật
(`0.969697`, xem [RUNNER.md](RUNNER.md)), median 3 lần, ≥ 30 task có điểm (33),
4 advisory fail ở `skills`, chốt `coverage < 1.0` không phát điểm, chốt oracle
fail-closed **trước** khi tốn tiền, và nhãn `is_model_measurement` sống sót qua
biên harness. Bốn script chống gian lận (`audit_oracle_grounding`,
`audit_prompt_leakage`, `check_agent_contract`, `check_leak_detector`) nay đã
được `ci-bench` gọi — trước đó CI **không** chạy chúng, tức các chốt đó chỉ
được bảo vệ bằng phép thử thủ công.

---

## 8. Nếu muốn mở rộng

| Muốn làm | Sửa ở đâu |
|---|---|
| Thêm check oracle cho domain mới | `domain_cross_checks()` |
| Thêm task | Thêm `<domain>/task.toml` + `oracle.json` vào `evaluation/tasks/` |
| Đổi chính sách noise | `compare()` (`noise_floor`) |
| Chạy agent thật | Truyền `--agent-cmd` trỏ tới adapter provider + set `KIRAAI_API_KEY` |
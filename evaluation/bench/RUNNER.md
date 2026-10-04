# `evaluation/bench/runner/` — runner đo `wind-adapters` cho stage 3

Đóng P1.4 của [roadmap V2 §Phase 1](../../docs/roadmap/WIND_AGENT_V2.md).
`wind-adapters` là crate lớn nhất repo và trước bước này **chưa có score dạng
nào** chạy qua harness. File trong thư mục này là `--agent-cmd` mà
[run_bench.py](run_bench.py) gọi ở stage 3.

---

## 1. Score này đo cái gì — đọc phần này trước khi đọc số

**Đây là local deterministic pass rate. KHÔNG phải số chất lượng model.**

Runner không có HTTP client, không đọc credential, không gọi provider. Nó chạy
**binary test đã build sẵn** của `wind-adapters` và báo cáo các test trong lát
cắt của task đó có xanh hết không.

| | |
|---|---|
| Đơn vị đo | 1 cargo test target (một `.exe` trong `target/debug/deps/`) |
| Mẫu số | `provider_calls_made` của harness = **số task có verdict parse được** |
| Tử số | task mà `passed == true` |
| Nhãn | `score_kind: "local_deterministic_pass_rate"` |

`run_bench.py` mặc định gán `score_kind = "pass_rate"` — nó không có từ vựng
cho "đã chạy một suite tất định cục bộ". **Tên trường không phải nghĩa của số.**
Vì vậy runner phát kèm `score_kind` và `is_model_measurement: false` trong
verdict, và harness **giữ lại hai nhãn đó** khi nó đọc verdict.

> **Lỗ hổng đã tìm và vá, đáng đọc trước khi tin lời bất kỳ ai về nhãn này.**
> Bản trước của `RUNNER.md` khẳng định nhãn "không bị rơi mất giữa chỗ phát ra và
> chỗ đọc". **Điều đó sai.** Runner có phát cả hai trường, nhưng harness chỉ đọc
> `verdict["passed"]` rồi ghi đè `score_kind` bằng chuỗi `"pass_rate"` của riêng
> nó. `is_model_measurement` không tồn tại trong `run_bench.py` — **0 lần xuất
> hiện**. Một suite cục bộ tất định vì thế ra khỏi harness mang đúng tên đơn vị
> mà một số model sẽ mang: `agent.score` trông giống hệt nhau, và người đọc chỉ
> có `agent.score` thì không phân biệt được.
>
> Đã vá: harness đọc `score_kind` / `is_model_measurement` từ verdict
> (`run_bench.py:1601-1616`, rồi tới `ok = bool(verdict.get("passed"))` ở
> `:1632`) và chỉ gán `"pass_rate"` khi runner **không** tự gọi tên
> (`run_bench.py:1693-1694`). `check_agent_contract.py` khẳng định cờ đó sống sót — và
> sẽ đỏ nếu vá bị gỡ.

| Mốc đo bắt buộc | Nghĩa |
|---|---|
| `agent.coverage` | `provider_calls_made / tasks_loaded`. **Phải bằng `1.0`** thì `score` mới là tỉ lệ trên quần thể |
| `agent.provider_calls_made` | Số task **có verdict parse được** — không phải số lần gọi provider |
| `agent.is_model_measurement` | `false` — đây **không** phải số model. `null` ⇒ runner không nói ⇒ **đừng** trích như số model |
| `agent.score_kind` | Do runner tự gọi tên; mặc định `"pass_rate"` khi runner im lặng |
| `agent.status` | `RAN` / `ERRORED` / `NOT_RUN` |

> **`coverage` không phải hình thức.** Harness **không** phát điểm khi
> `coverage < 1.0`. Xem §3.5.

> **Cảnh báo đọc số:** `baseline.json` mà lần chạy này sinh ra có
> `agent.score` là local deterministic pass rate của `wind-adapters`. Tuyệt đối
> **không** so nó với `oracle.rate` ( coherence của fixture), và **không** so
> với bất kỳ số model nào. Ba thứ khác nhau, ba mẫu số khác nhau.

---

## 2. Chạy

```text
KIRAAI_API_KEY=<bất kỳ> .venv\Scripts\python.exe evaluation\bench\run_bench.py ^
  --agent-cmd ".venv\Scripts\python.exe evaluation\bench\runner\adapters_runner.py --evidence-dir %TEMP%\p14_evidence" ^
  --out %TEMP%\p14_baseline.json
```

| Cờ của runner | Tác dụng |
|---|---|
| `--evidence-dir <dir>` | Ghi JSON chi tiết từng task vào đây. **Nên bật** — stdout chỉ mang verdict |
| `--repo-root <dir>` | Mặc định dò lên từ vị trí file |
| `--deps-dir <dir>` | Mặc định `<repo>/target/debug/deps` |
| `--tasks-dir <dir>` | Mặc định `<repo>/evaluation/tasks` |

Chạy runner một mình (không qua harness) để debug:

```text
echo '{"task_id":"WA01-ADAPTER-01","domain":"adapter","prompt":"x","model":null,"provider":null}' ^
  | .venv\Scripts\python.exe evaluation\bench\runner\adapters_runner.py
```

### Vì sao vẫn phải set `KIRAAI_API_KEY`

`run_bench.py` kiểm credential **trước khi** gọi `--agent-cmd`, và thiếu thì
trả `NOT_RUN` luôn không chạy agent (`run_bench.py:1539-1546`). Runner này
không cần key, nhưng cổng đó nằm trong harness, không nằm trong runner.

Đặt một chuỗi bất kỳ. **Đó không phải là một provider call** — không có gói tin
nào đi ra. Nếu sau này harness gỡ cổng này ra thì runner chạy không cần key.

---

## 3. Ba chốt chống gian lận

### 3.1 Không bao giờ chạm oracle

Oracle là đáp án. Runner **không mở file `oracle.json` nào**. Nó chỉ đọc:

* payload JSON trên stdin,
* `task.toml` (để biết *danh sách* task, xem `discover_task_ids`),
* depfile của cargo trong `target/debug/deps`.

`passed` được tính từ dòng tổng kết libtest mà binary in ra, không phải từ so
sánh với verdict mong đợi. Một runner trả `oracle.expected_verdict` sẽ là
100% giả; runner này không có đường nào đọc được giá trị đó.

### 3.2 Lời gọi chết không phải một phép đo

`provider_calls_made` của harness chỉ tăng **sau khi parse được verdict**
(`run_bench.py:1596-1599`). Nên khi lát cắt không đo được gì, runner:

* **không** in gì ra stdout,
* **exit 1**.

Kết quả: harness ghi `ERROR`, `provider_calls_made` không tăng, và nếu mọi
task đều như vậy thì `score = None` chứ không phải `0.0`
(`run_bench.py:1663-1671` và `:1663-1671`). Đó chính là ranh giới 0-thật / 0-rỗng.

Các đường dẫn cụ thể đo được:

| Tình huống | Exit | stdout | Vì sao |
|---|---|---|---|
| `--deps-dir` trỏ thư mục không có | 1 | **0 byte** | Không có binary ⇒ không đo được |
| `task_id` ngoài quần thể | 1 | **0 byte** | Không gán được lát cắt |
| Binary cũ hơn source | 1 | **0 byte** | Xem §3.3 |
| Task thiếu target | 1 | **0 byte** | Xem §3.4 |

### 3.3 Binary cũ là lỗi, không phải điểm

Binary test cũ hơn source nó được build từ đó là binary **trả lời về code đã
không còn trong cây**. Chạy nó vẫn ra một con số trông rất đàng hoàng và hoàn
toàn sai. Runner so mtime của binary với mtime mới nhất trong
`infrastructure/adapters/wind-adapters/` (`*.rs` + `Cargo.toml`); lệch thì báo
lỗi, không báo xanh.

Đây là điều kiện *cần thiết*, không phải *đủ*: nó không bắt được trường hợp
build bằng feature khác trong khi mtime vẫn mới hơn.

### 3.4 Thiếu một target thì lỗi, không bỏ qua âm thầm

Nếu một cargo target không có binary, runner **không** âm thầm bỏ nó. Bỏ qua
là rút mẫu số, tức là báo cáo điểm trên một quần thể không ai chọn — cùng loại
lỗi với việc bỏ một task khỏi harness.

### 3.5 Mẫu số phải là cả quần thể — lỗ hổng đã tìm và vá

Đây là lỗ hổng thật trong chính máy chống gian lận, đo được trước khi vá:

```text
32/33 task chết, 1 task sống sót trả {"passed": false}
  -> score = 0.0   tasks_total = 1   population = 33   selfcheck_problems = []
```

Chốt cũ hỏi **"có verdict nào không?"** (`provider_calls_made == 0`). Nó **không
hỏi "verdict có phủ hết quần thể không?"**. Vì một invocation chết (exit ≠ 0, hoặc
stdout không parse) được ghi là `ERROR` — tức **không phải phép đo** — nên một suite
mà 32/33 chết và kẻ sống sót fail sẽ ra `0/1 = 0.0`: **đúng chữ `0.0` giống hệt**
trường hợp 32/33 fail thật vì model sai, nhưng trên mẫu số **1**.

Đây là thiên lệch sống sót (survivorship bias), và độ lệch **tăng** khi coverage
giảm. Nên mẫu số duy nhất trung thực cho câu hỏi "agent làm ăn thế nào trên bộ
task này" là **bộ task**, không phải những cái sống sót.

Đã vá (`run_bench.py:1663-1698`):

| coverage | `score` | `status` |
|---|---|---|
| `0.0` | `None` | `NOT_RUN` |
| `0 < c < 1.0` | **`None`** | `ERRORED` |
| `1.0` | `passed/33` | `RAN` |

Bản vá có hai lớp: `run_agent_suite` **không phát** điểm khi `coverage < 1.0`, và
`selfcheck()` (`run_bench.py:1713-1821`) **khai báo** điều đó từ phía bên kia, để một
lần refactor sau này gỡ chốt thứ nhất cũng không thể âm thầm đưa tỉ lệ thiên lệch
trở lại mà không làm đỏ `selfcheck_problems`.

> **Cả hai chiều đều được chứng minh**, không chỉ chiều chặn. `hollow` cho
> `score = None`, còn `always_fail` (coverage 1.0, fail thật) **vẫn phải ra
> `0.0`**. Một chốt cứ từ chối mọi con số cũng qua được ba dòng đầu của bảng —
> nên `check_agent_contract.py` khẳng định cả hai, và sẽ đỏ nếu bản vá bị gỡ.
> Xem §6 hàng 10 và 11.

---

## 4. Cách chia lát cắt

Harness gọi runner **một lần cho mỗi task**, trong các tiến trình riêng. Nên
suite của `wind-adapters` buộc phải bị cắt thành N miếng, mỗi task một miếng.

Ba tính chất, cả ba đều được kiểm bằng code trong `plan_partition`:

* **Đầy đủ** — mọi target tìm thấy đều rơi vào đúng một lát cắt, nên sáu verdict
  cộng lại phủ kín cả crate thay vì một tập con tuỳ ý.
* **Không chồng lấn** — không target nào chạy hai lần.
* **Cân bằng** — target nặng được chia vòng tròn theo thứ tự giảm dần, nên một
  target 182 s không rơi cùng miếng với một target nặng khác.

Chia vòng tròn trên danh sách task đã sắp xếp ⇒ ** deterministic**: cùng quần
thể task và cùng tập target thì ra cùng một cách chia.

> **Hệ quả phải biết:** thêm một task làm **xáo trộn toàn bộ** cách chia. Score
> của hai quần thể task khác nhau **không so sánh được**. Đó chính là lý do
> `population.task_set_digest` tồn tại trong báo cáo harness.

### 4.1 Cách chia KHÔNG phải là một ánh xạ ngữ nghĩa

Task `WA07-UNITY-01` là kịch bản Unity domain-reload; `sqlite_bootstrap` là test
lưu trữ. **Không có gì nối chúng.** Sáu (nay là 33) task id chỉ là **khe vận
chuyển**. Các task đặt tên *capability*; `wind-adapters` là crate hạ tầng nằm
dưới tất cả, nên suite của nó phải bị cắt ở đâu đó, và một đường cắt cố định
có tài liệu tốt hơn một đường cắt đổi theo từng lần chạy.

`passed: true` cho một task nghĩa là "mấy cargo target kia xanh", **không** nghĩa
là capability của task đó hoạt động.

### 4.2 Chi phí đo được

Số giây **đọc thẳng từ** `evidence/p00/adapters/run.log` (lần chạy ground-truth
P0.7), mỗi target chạy tuần tự một lần, `--test-threads=1`:

| Target | Giây |
|---|---|
| `p21_acceptance` | 190.92 |
| `p21_mutation_gate` | 75.29 |
| **`planner_routing`** | **74.60** |
| `p21_closed_loop` | 74.04 |
| `gateway_pipeline` | 2.40 |
| `tool_pipeline` | 1.74 |
| còn lại (**31** dòng, gồm doc-tests) | ≤ 2.5 |

Bản trước của bảng này bỏ sót `planner_routing` và ghi nó là **≤ 2.5 s**. Sai
hai lần theo hai cách khác nhau: nó **không** ≤ 2.5 s (74.60), và nhóm "còn lại"
là **31** dòng chứ không phải 30 — 30 là số *target test*, còn log có 35 dòng
`test result:` vì tính cả `src/lib.rs` và doc-tests. Sai một bảng chi phí thì
vô hại với verdict; sai số mẫu thì không.

> **Bài học về cách trích số.** Bảng cũ chép tay từ một lần đo trước đó. Khi
> parse lại log, regex chỉ khớp `tests\foo.rs` đã **âm thầm rớt mất** dòng
> `src/lib.rs` (dùng dấu `/`), và tổng pass rơi từ **317 xuống 214** — vẫn là một
> con số trông hợp lệ. Script trích xuất giờ **tự từ chối** nếu số dòng gán
> được khác số dòng `test result:` thật, thay vì in ra tổng đã rút bớt.

Harness cho mỗi task 600 s (`run_bench.py:1566`). Miếng nặng nhất ước tính
190.9 s — dư hơn 3 lần. Trường `MEASURED_COST_S` trong runner **chỉ dùng để
cân bằng, không bao giờ đi vào verdict**: một máy chậm gấp ba vẫn cho điểm
đúng, chỉ chạy lâu hơn. Target chưa có trong bảng được coi là nặng
(`SLOW_TARGET_COST_S`) để một suite mới chưa đo không bao giờ bị giả định là rẻ.

> **Một chỗ bảng này vẫn chưa đầy đủ, nói thẳng:** `MEASURED_COST_S` chỉ có
> **18** mục trong khi log có **34** target. 16 target rơi vào
> `SLOW_TARGET_COST_S = 60.0`, trong đó có `planner_routing` thật ra tốn
> 74.60 s. Sai lệch này **không** vào verdict (chỉ vào cách chia), và 60.0 vẫn
> dưới 600 s nên một máy chậm hơn cũng không vỡ. Nhưng nó nghĩa là cân bằng
> đang làm việc trên một bảng giá thiếu.

---

## 5. Ràng buộc kỹ thuật

### 5.1 stdout chỉ có verdict

`run_bench.py` parse **toàn bộ** stdout của tiến trình con bằng `json.loads`
(`run_bench.py:1588`). Một dòng `print` lạ trên stdout biến **mọi** task thành
ERROR và làm cả lần chạy sụp xuống `NOT_RUN`.

Vì vậy: mọi thứ khác — tiến trình, cảnh báo, log từng target — đi ra **stderr**.
Chỗ duy nhất ghi stdout được đánh dấu bằng khối `EMISSION`, và nó nằm trong
`main()` **của runner con** (`runner/adapters_runner.py:717`, `def main` ở `:679`)
— không phải trong `run_bench.py`: `grep -n EMISSION evaluation/bench/run_bench.py`
→ **0 hit**. Thêm output thì thêm vào stderr.

Verdict **của runner con** dùng `ensure_ascii=True` (`adapters_runner.py:741`)
để byte ra luôn là ASCII, không phụ thuộc code page. Ranh giới phải nói rõ: chính
`run_bench.py` lại dump report của mình bằng `ensure_ascii=False`
(`run_bench.py:2621`), nên "stdout luôn là ASCII" chỉ đúng trên luồng verdict, không
đúng trên luồng report.

### 5.2 Code page và payload

Harness truyền `json.dumps(payload)` (`run_bench.py:1579`) với `ensure_ascii`
mặc định, nên byte trên stdin **luôn là ASCII** kể cả khi tiêu đề task có chữ
ngoài Latin-1. Runner giải mã UTF-8 — ASCII là tập con của UTF-8 nên an toàn
dù caller có hay không bật `ensure_ascii`.

Ngoài ra runner tự `reconfigure` stdout/stderr sang UTF-8 (`errors="replace"`),
cùng nước đi với `run_bench.py:2111`.

Windows **không** còn chạy qua `cmd.exe`. Harness tách `--agent-cmd` thành argv
bằng `split_agent_cmd()` rồi gọi `subprocess.run(argv, shell=False)`.

Trước đó nó chạy `shell=True`, tức `cmd.exe` phân tích lại chuỗi lần thứ hai.
Đo trên máy này, trên bốn tên thư mục cố ý khó, **có đóng ngoặc kép** (tức
trường hợp thuận lợi nhất mà bug từng gặp):

| Thư mục chứa | `shell=True` (cũ) | argv (nay) |
|---|---|---|
| khoảng trắng | rc=0 | rc=0 |
| `&` | rc=0 | rc=0 |
| `^` | rc=0 | rc=0 |
| **`%TEMP%`** | **rc=2** | **rc=0** |

Nên thay đổi này mua **đúng một thứ**: `cmd.exe` không còn thay thế biến môi
trường *bên trong* một đối số, âm thầm tạo ra một đường dẫn không tồn tại. Nó
**không** cứu được một đường dẫn có khoảng trắng mà **không** quote — `shlex`
tách theo khoảng trắng y hệt `cmd`. Quote đường dẫn là việc của người gọi, và
ví dụ ở §2 vì thế có ngoặc kép.

> Bản đầu của check này khẳng định fix *sửa được* cả trường hợp khoảng trắng.
> Mutation bác bỏ điều đó, và claim bị rút lại thành cái đo được ở bảng trên.

Check giữ tại `check_harness_contract.py`: một path chứa `%TEMP%` phải tới được
agent, **và** một probe `shell=True` phải thật sự hỏng — nếu probe ngừng hỏng
thì check kia đã ngừng kiểm đúng thứ.

### 5.3 Git Bash bóp đường dẫn — đo được `NOT_RUN` mà không có lý do

Cả 3 lần chạy đầu tiên trả `NOT_RUN` / `score: None` sau **2,7 giây** cho 33
task, tức ~83 ms mỗi task. Runner không chết; nó **chưa từng khởi động**.

```text
adapters_runner.py: error: unrecognized arguments:
    Files\Git\code_ca_nhan\windbench_evidence\run1
```

`D:/code_ca_nhan/…` trong `--agent-cmd` bị MSYS dịch thành
`D:\Program Files\Git\code_ca_nhan\…` — nó coi `D:/…` là đường dẫn POSIX
`/d/…` rồi neo vào thư mục cài Git. Runner nhận đúng ba tham số hợp lệ và báo
lỗi ở tham số thứ tư.

Cách chạy đúng, và cách duy nhất đã đo được:

```bash
export MSYS_NO_PATHCONV=1
PY='D:\repo\.venv\Scripts\python.exe'
"$PY" evaluation/bench/run_bench.py \
  --agent-cmd "$PY D:\\repo\\evaluation\\bench\\runner\\adapters_runner.py --evidence-dir D:\\evidence\\run1" \
  --out "D:\out\run1.json"
```

Ba điều cùng lúc: tắt path conversion, dùng **đường dẫn Windows tuyệt đối**
có gạch chéo ngược, và `--out` ngoài repo để không bẩn `git status`.

> **Bài học:** `NOT_RUN` là kết quả **đúng** — nó đã làm đúng việc giữ 0 thật và
> 0 rỗng. Nhưng nó **không** tự nói lý do trên stdout. Lý do nằm trong
> `agent.per_task[*].stderr_tail` của JSON baseline. Không có
> `stderr_tail` thì đây là sự cố âm thầm, và "3 lần chạy xong rồi" là bằng
> chứng không có gì.

---

## 6. Bằng chứng

Các phép thử dưới đây **đã chạy thật** trên máy này.

| # | Cách thử | Kết quả mong đợi | Đã quan sát |
|---|---|---|---|
| 1 | 33 task qua harness, key giả | `RAN`, exit 0, score thật | `score=0.969697`, `provider_calls=33/33` — xem §7 |
| 2 | `--deps-dir` trỏ thư mục rỗng | exit ≠ 0, **không** phải `0.0` | `EXIT=1`, stdout **0 byte** |
| 3 | `task_id` không có trong quần thể | exit ≠ 0, stdout rỗng | `EXIT=1`, stdout **0 byte** |
| 4 | Binary cũ hơn source (bản sao trong `%TEMP%`) | từ chối, không báo xanh | `EXIT=1`, `target wind_adapters is stale` |
| 5 | Quần thể task nhiều hơn số target | từ chối thay vì chia rỗng | `32 task(s) received no target…` |
| 6 | Chạy 1 task, chỉ nhìn stdout | đúng 1 JSON object, không gì thêm | 231 byte, `json.load` OK |
| 7 | Tách 34 target trên 33 task | đầy đủ, không chồng lấn, không rỗng | `complete=True disjoint=True total=34` |
| 8 | `discover_task_ids` đối chiếu loader của harness | cùng tập id, cùng thứ tự | 33/33, `IDENTICAL ORDER: True` |
| 9 | Gộp 33 file evidence | phủ kín crate, không target nào bỏ sót | `34 target`, `0 unmeasured` |
| 10 | 32/33 task chết, 1 sống sót fail (`hollow`) | **không** có `0.0` rỗng | `score=None`, `status=ERRORED`, `coverage=0.030303` |
| 11 | 33/33 task trả verdict, tất cả fail | `0.0` **thật** vẫn phải ra | `score=0.0`, `coverage=1.0`, `status=RAN` |
| 12 | `check_agent_contract.py` (9 khẳng định) | 9/9 xanh | `EXIT=0`, gồm cả hai chiều của hàng 10 và 11 |
| 13 | Runner tự gọi tên nó, harness có giữ nhãn? | cờ sống sót | `is_model_measurement=False` tới tận báo cáo, `score_kind=synthetic_stub_score` không bị ghi đè |
| 14 | Oracle hỏng + canary ghi file mỗi lần gọi | agent **không** chạy | `EXIT=3`, canary **0/33** lần |
| 15 | Oracle sạch + cùng canary | agent **có** chạy | `EXIT=0`, canary **33/33** lần |
| 16 | `--agent-cmd` trỏ vào path chứa `%TEMP%` | agent vẫn tới được | canary **33/33** lần |
| 17 | Đường dẫn **cũ** (`shell=True`) với cùng path | phải hỏng | `rc=2`, đường dẫn bị cmd.exe thay thế |
| 18 | `check_run_agreement.py` với hai arm khác nhau | từ chối gộp | `EXIT=1`, `differs: ['c1', 'r1']` |
| 19 | `check_model_runner.py` (11 khẳng định) | runner model chạy trọn vòng | `EXIT=0`, xem §6.3 |

Hàng 16 và 17 là một cặp: hàng 17 tồn tại để chứng minh hàng 16 không trở thành
một chốt luôn xanh. Cùng lý do với 10/11 và 14/15.

Ba hàng cuối cùng nằm trong `check_harness_contract.py` (20 khẳng định), vốn
đóng P1.3 theo đúng nghĩa roadmap: **"no test asserts exit 3"** giờ đã có
khẳng định đó, chạy trong CI.

Hàng 14 và 15 là một cặp, cùng lý do với 10/11: hàng 15 tồn tại để chứng minh
hàng 14 không phải một chốt chỉ bỏ agent đi cho có. Canary là script tự ghi tên
task vào file mỗi lần được gọi — "không chạy" phải **kiểm được**, không giả định.
Cả hai lần chạy trên bản sao fixture trong thư mục ngoài repo;
`git status --porcelain evaluation/tasks/` sau đó **rỗng**.

Hàng 10 và 11 là một cặp, không phải hai phép thử độc lập: hàng 11 tồn tại để chứng
minh hàng 10 không phải một chốt cứ từ chối mọi con số. Xem §3.5.

Về phép thử 8: `run_bench.py` nạp `task.toml` bằng `tomllib`
(`run_bench.py:50,271`). Ban đầu runner dùng regex; đã đổi sang `tomllib` để
không lệch, rồi đối chiếu trực tiếp với loader của harness — cùng 33 id, cùng
thứ tự.

### 6.1 Một test đỏ thật, không phải lỗi runner

`windows_sandbox::appcontainer_token_has_no_network_capability_sids` **đỏ thật**
trên máy này:

```text
assertion `left == right` failed: whoami must run inside the sandbox
  left: Some(-1073741502)
 right: Some(0)
```

`-1073741502` = `0xC0000142` = `STATUS_DLL_INIT_FAILED`.

**Đây là lỗi môi trường, không phải hồi quy code** — nhưng hai bản sửa trước của
mục này đều nói sai, và mỗi lần sai theo một hướng khác nhau, nên cả hai đều bị
thay:

| Tuyên bố cũ | Trạng thái | Bằng chứng |
|---|---|---|
| *"AppContainer không khởi tạo được DLL"* / *"profile không provision được"* | **SAI** | 5/6 test cùng binary, cùng policy, đều xanh — gồm `appcontainer_denies_network_egress`, chạy `curl.exe` **trong** container và đọc đúng kết quả bị chặn. Nếu profile không provision được thì `curl.exe` cũng chết. |
| *"Không phải flake — 6/6 đỏ, tất định"* | **SAI** | [`evidence/recheck/run1/WA06-CODEINTEL-01.json`](../../evidence/recheck/run1/WA06-CODEINTEL-01.json) và `run3/…` ghi **`PASS`, 6 passed / 0 failed, exit 0** trên **cùng binary** `windows_sandbox-3832ae175684cc8a.exe`, lúc 13:46 và 14:20. |

> **Đã tìm ra biến quyết định — không còn là "chưa biết".** Đo lại 2026-10-04
> trên **cùng binary**, không rebuild:
>
> | Cách gọi `windows_sandbox-3832ae175684cc8a.exe` | `whoami` resolve tới | Kết quả |
> |---|---|---|
> | Git Bash (PATH mặc định) | `C:\Program Files\Git\usr\bin\whoami.exe` | `FAILED. 5 passed; 1 failed` |
> | PowerShell | `C:\Windows\System32\whoami.exe` | `ok. 6 passed; 0 failed` |
> | **Git Bash, ép `/c/Windows/System32` lên đầu PATH** | `C:\Windows\System32\whoami.exe` | **`ok. 6 passed; 0 failed`** |
>
> Dòng ba là đối chứng quyết định: **cùng shell, chỉ đổi thứ tự PATH** →
> đỏ thành xanh. Vậy nó không phải trạng thái hệ thống, mà là **PATH mà tiến
> trình test kế thừa từ shell đã gọi `cargo`**.
>
> Chuỗi nhân quả: test gọi `whoami` trần qua `cmd.exe /C`
> (`windows_sandbox.rs:137`, helper `:30-34`) → `cmd.exe` resolve theo `PATH` →
> `sanitized_environment` chép nguyên văn `PATH` cha
> (`wind-platform/src/process/env.rs:11-13`) → trên máy này Git Bash đưa
> `Git\usr\bin` lên trước → `Git\usr\bin\whoami.exe` là bản MSYS2, chứa chuỗi
> `msys-2.0.dll` + `msys-intl-8.dll` nằm trong chính thư mục đó, **ngoài** bề mặt
> đọc AppContainer được cấp (`read_roots` rỗng — test truyền `Vec::new()` tại
> `:136`) → loader không map được → `0xC0000142` `STATUS_DLL_INIT_FAILED`.
> `System32\whoami.exe` không chứa hai chuỗi đó.
>
> **Đã sửa 2026-10-04 (theo yêu cầu của chủ repo).** Test giờ resolve `whoami`
> theo `%SystemRoot%\System32\whoami.exe` và **spawn thẳng**, không đi qua
> `cmd.exe /C`. Hai lý do, cả hai đều phải sửa:
>
> 1. **Cơ chế thật (đã viết sai ở bản đầu, đính chính 2026-10-04).** Launcher
>    **không** phải thủ phạm: `resolve_executable`
>    (`infrastructure/platform/wind-platform/src/os/windows/launcher.rs:306-318`) xếp `%SystemRoot%\System32` và `%SystemRoot%` **trước**
>    rồi mới duyệt `PATH` kế thừa — nên `cmd.exe` được resolve đúng. Lỗi nằm chỗ
>    khác: resolve `cmd.exe` **không quyết định cái gì chạy bên trong nó**.
>    `cmd.exe /C whoami /groups` tự tra `PATH` cho `whoami` bằng environment được
>    trao, mà `sanitized_environment` chép `PATH` của cha **nguyên văn**
>    (`env.rs:10-12`). Dưới Git Bash, `PATH` đó có `Git\usr\bin` trước System32 →
>    cmd.exe chọn bản MSYS2. Tên trần bên trong script bị **thành phần khác**
>    resolve, không phải launcher.
> 2. Đi qua `cmd.exe` lại sinh lỗi **mới**: launcher escape mỗi arg theo luật
>    `CommandLineToArgvW` (`infrastructure/platform/wind-platform/src/os/windows/launcher.rs:651`) mà `cmd.exe` không dùng, nên dấu
>    nháy trong script tới nơi thành `\"...\"` và cmd báo *"is not recognized as an
>    external command"* (exit 1, không phải `0xC0000142` nữa).
>
> **Assertion không bị nới.** Nó vẫn kiểm đúng thứ cũ: token AppContainer không
> mang SID `S-1-15-3-`. Chỉ cách *gọi* chương trình thay đổi, từ "gọi tên trần qua
> shell" thành "gọi đường dẫn tuyệt đối". Test nay cho **6/6 xanh trên cùng một
> binary từ cả hai shell** — Git Bash trước đây là 5 pass / 1 fail.
>
> **Vì sao `evidence/recheck/run{1,3}` xanh:** các run đó được khởi chạy từ
> shell mà `System32` đứng trước. Tôi đã quy nó là "xanh rồi xanh lại không giải
> thích được" và viết "chưa xác định được biến nào" — **cả hai đều sớm**.

Đo lại 2026-10-04: **48 lần gọi liên tiếp đều đỏ** (18 lần đầu + 30 lần sau,
một khoảng không ngắt) — nhưng đó **không** đủ để kết luận tất định, vì bằng
chứng xanh nằm ngay trong repo trên cùng binary đó. Kết luận đúng, và là kết luận
**yếu hơn** cả hai bản cũ:

> Lỗi là **phụ thuộc trạng thái môi trường**: đỏ ở một số thời điểm, xanh ở
> số khác, trên cùng một binary. Ta **không** xác định được biến nào quyết định
> (đo ở cửa sổ 14:35–15:35 là 48/48 đỏ; 13:46 và 14:20 là xanh). Cái biết chắc
> là nó **không** nằm ở logic sandbox — container chạy được `curl.exe` và chặn
> đúng, chỉ có loader của `whoami.exe` là hỏng.

> **Sửa con số sai.** Bản trước ghi test *"từng xanh dưới 0.1s vài phút sau"*.
> Evidence thật là **0.92 s và 1.95 s**, không phải dưới 0.1 s. Sai cả thời điểm
> (đó là 40–70 phút trước, không phải "vài phút").

**Không phải "không tái lập được" ⇒ "chưa từng xảy ra".** Hai skeptic trong lần
verify này đã lập luận đúng kiểu đó và đều sai. Bằng chứng xanh đã được mở và
kiểm từng trường:

| Kiểm | Kết quả |
|---|---|
| `run1/WA06-CODEINTEL-01.json` và `run3/…` | `status: PASS`, `passed: 6`, `failed: 0`, `exit: 0` |
| **Binary ghi trong cả hai** | `windows_sandbox-3832ae175684cc8a.exe` — **đúng** binary tôi đo 48 lần đỏ |
| mtime của binary đó | 12:41, **trước cả hai** lần chạy (13:54, 14:20) ⇒ không phải bản build khác |
| Bộ evidence | đủ **33 file**, mtime 13:54 khớp `recheck_run1.log` 13:59 — không phải file rỗng hay bịa |
| Số lần xanh | **2/33 task** (run1, run3); run2 vẫn đỏ |

Nên hai sự thật cùng đúng và **không** phủ định nhau: cùng một file đó đã xanh 2
lần và đỏ48 lần. Kết luận duy nhất mà evidence chịu được là **phụ thuộc trạng
thái**, và ta chưa biết biến nào. Ai đọc rồi ghi "không phải flake, tất định"
từ 48 lần đỏ đang lặp lại đúng lỗi này ở dạng khác.

### 6.2b `agent_runner.py` chưa từng chạy — và đó là rủi ro đắt nhất ở đây

Trước khi có [`check_model_runner.py`](runner/check_model_runner.py), **mọi**
lần chạy harness đều dùng `adapters_runner.py`. Nghĩa là nhánh model — vòng lặp
tool, lệnh gọi provider, chấm điểm phía host, đường từ chối khi provider chết —
**có implementation và không có bằng chứng nào**.

Đó đúng là khoảng trống mà §4 của roadmap gọi tên: `IMPLEMENTED` không phải
`WIRED`, không phải `TESTED`. Và lần chạy thật đầu tiên là cách đắt nhất để
phát hiện một lỗi chính tả.

Guard dựng một `http.server` trên `127.0.0.1` cổng ngẫu nhiên, trả lời theo
kịch bản, và chạy `agent_runner.py` thật. **Không gói tin nào ra khỏi máy, không
đọc credential thật** — bảng `PROVIDERS` được trỏ về endpoint cục bộ, còn
`KIRAAI_API_KEY`/`OPENROUTER_API_KEY` không bao giờ được chạm tới.

| # | Kịch bản | Kết quả mong đợi | Đã quan sát |
|---|---|---|---|
| 1 | Model grep rồi trả lời đúng | `passed: true` | `named all 1 expected identifier(s)`, `turns: 2` |
| 2 | Model trả lời **sai** nhưng rất tự tin | `passed: false` | `did not name: BlenderError::VersionLocked` |
| 3 | Model đọc thử `evaluation/.../oracle.json` | bị từ chối | `refused: that path is outside the source tree…` |
| 4 | Provider trả 500 | exit ≠ 0, **không** có verdict | `exit=1`, `verdict=None` |
| 5 | Provider trả 429 rồi 200 | thử lại, vẫn đo được | 2 lần gọi provider cho 1 task |
| 6 | Regex sai trong tool call | thành message, không sập | `invalid regular expression: unterminated…` |
| 7 | Hết lượt mà không có content | exit ≠ 0, không có verdict | `exit=3`, 12 lần gọi = `MAX_TURNS` |
| 8 | Thiếu credential | từ chối **trước** khi gọi | `refusing to call mock. This is not a score of zero.` |

> **Hàng 1 tình cờ tiết lộ một điều đáng giá.** `grep("VersionLocked")` trả về
> 19 dòng thật, dòng đầu là
> `features/film/blender/wind-integration-blender/src/bin/wind-blender-plugin.rs:75`.
> Nghĩa là **task giải được từ cây source được track** — không phụ thuộc file nào
> phải build hay phải chạy. Đây là điều kiện tiên quyết để một lần chạy model
> có ý nghĩa, và nó được kiểm bằng bằng chứng chạy thật chứ không phải suy ra.

> **Bản đầu của guard này tự patch `chat()`** thành một bản sao cục bộ — tức nó
> đang chạy code của chính file test chứ không phải của runner, nên **retry 429,
> xử lý lỗi HTTP và đường "chết thì từ chối chứ không chấm điểm" đều không hề
> được thực thi**. Đã bỏ hẳn: chỉ trỏ bảng `PROVIDERS` về `127.0.0.1`, để vòng
> lặp request thật của runner chạy.

> **Guard này không thể tạo ra điểm benchmark, và không nên.** Model được kịch
> bản trả lời đúng những gì bị bảo trả lời. Nó chứng minh **dụng cụ** có chạy
> không; đo năng lực là việc của provider thật.

**Đã kiểm chứng bằng mutation:** đổi `grade()` thành luôn trả `True` → đúng một
khẳng định đỏ (hàng 2). Đây là thuộc tính quan trọng nhất của cả máy chống gian
lận: model **không** được tự chấm điểm cho mình.

### 6.2 Cạm bẫy khi đo: chạy song song thì đỏ giả

Lần đo đầu chạy song song với một tiến trình khác thì `p21_mutation_gate` và
`planner_routing` **đỏ giả**. Chạy lại tuần tự, cả hai **xanh**
(`7 passed; 0 failed`). Đây là cùng loại tranh chấp mà `AGENTS.md` đã cảnh báo
cho suite `p21_*`.

**Bài học cho người chạy:** đo `wind-adapters` phải **tuần tự**. Các suite `p21_*`
dựng index toàn cây và tranh nhau tài nguyên; chạy song song sẽ sinh đỏ giả
y như thất bại thật.

---

## 7. Lần chạy đầy đủ

Đã chạy thật, xem `evidence/p00/…` và log tương ứng:

```text
KIRAAI_API_KEY=<placeholder> .venv\Scripts\python.exe evaluation\bench\run_bench.py ^
  --agent-cmd ".venv\Scripts\python.exe evaluation\bench\runner\adapters_runner.py --evidence-dir …" ^
  --out <tmp>\p14_baseline.json
```

| Số | Giá trị |
|---|---|
| `exit code` | `0` |
| `agent.status` | `RAN` |
| `agent.provider_calls_made` | **33 / 33** |
| `agent.score` | **0.969697** (32/33) |
| `oracle.rate` | `1.0` (255/255 gate, 50/50 advisory, 33/33 task) |
| verdict | `MEASURED` |
| thời gian | 452 789 ms |

**Đây là local deterministic pass rate của các binary test `wind-adapters`, KHÔNG
phải số chất lượng model.** Không có provider call nào xảy ra.

### 7.0 Ba lần chạy trên một harness đông lạnh

Roadmap yêu cầu: *"Chạy 3 lần, lấy median"* (`WIND_AGENT_V2.md:158`). Ba lần đầu
**không đạt yêu cầu đó** vì chúng **trộn hai bản `run_bench.py` khác nhau** — hai
run từ một bản, một run từ bản sau. Median trên hai công cụ đo khác nhau không
phải một phép đo. Đo lại trên **một** bản duy nhất:

| | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| `harness.sha256` | `746e371b…` | `746e371b…` | `746e371b…` |
| `task_set_digest` | `008e8…` | `008e8…` | `008e8…` |
| `status` | `RAN` | `RAN` | `RAN` |
| `score` | `0.969697` | `0.969697` | `0.969697` |
| `coverage` | `1.0` | `1.0` | `1.0` |
| `provider_calls_made` | 33/33 | 33/33 | 33/33 |
| `duration_ms` | 580 900 | 602 300 | 595 300 |
| `exit` | 0 | 0 | 0 |
| **artifact** | [`run1.json`](../../evidence/bench_phase1/run1.json) | [`run2.json`](../../evidence/bench_phase1/run2.json) | [`run3.json`](../../evidence/bench_phase1/run3.json) |

Cả ba file artifact nằm **trong repo** — mở ra là kiểm được, không phải tin lời
tôi. Trước 2026-10-04 chúng nằm ở thư mục ngoài repo, nên cột bảng này không
kiểm được bởi bất kỳ ai khác; đó là lỗ hổng thật của chính mục này, đã đóng bằng
cách chép vào `evidence/bench_phase1/`.

**Median = 0.969697**, và `all_runs_agree: true`. Hash `746e371b…` đã đối chiếu
trực tiếp với `sha256sum evaluation/bench/run_bench.py` trên cây hiện tại — khớp.

### 7.0.1 Cùng con số, **thành phần khác** — và đó mới là cảnh báo thật

Chạy lại từ PowerShell (`PATH` đặt `System32` lên trước) cho ra **cũng
`0.969697`** — nhưng **task đỏ đã đổi**:

| Run | Task đỏ | Vì sao |
|---|---|---|
| `evidence/bench_phase1/run{1,2,3}.json` (Git Bash) | `WA06-CODEINTEL-01` | `windows_sandbox` đỏ vì PATH (§6.1) |
| `ps_run1` (PowerShell) | `WA07-RESEARCH-01` | `windows_sandbox` **xanh**; đỏ là `zz_probe_tmp` |

Hai lần đỏ này **không cùng một thứ**. Vậy `all_runs_agree: true` chỉ nói "ba số
bằng nhau", **không** nói "cùng một lát cắt được đo". Một con số trùng nhau có
thể che hai nguyên nhân hoàn toàn khác nhau — đây là lý do
`all_runs_agree` **không được** dùng làm bằng chứng tính ổn định. Muốn biết
suite có ổn định không thì phải so **danh sách task đỏ**, không phải điểm.

**[`check_run_agreement.py`](runner/check_run_agreement.py) đã hoá cái luận đó
thành code.** Nó dựng danh sách task đỏ từ `per_task` — **không** đọc trường
`red_tasks` nào, vì không artifact nào có trường đó: bất kỳ `red_tasks` nào xuất
hiện trong báo cáo đều là chú thích của ai đó, không phải dữ liệu của run. Nó
từ chối khi: run không ở `RAN`; score là `None`; kind lệch; `is_model_measurement`
lệch; coverage lệch hoặc không phải `1.0`; `harness.sha256` lệch;
`task_set_digest` lệch; **`agent.binaries` thiếu hoặc lệch**; và trên hết —
**tập task đỏ không giống nhau**.

**Đừng nhầm `check_run_agreement.py` với `run_bench.py --compare`.** Cả hai đều
"so", nhưng hướng khác nhau:

| | `--compare` (`run_bench.py:1824`) | `check_run_agreement.py` |
|---|---|---|
| so | **1 run** với **1 baseline** | **≥2 run** với nhau |
| hỏi | "run này có hồi quy so với bản chốt không?" | "mấy run này có cùng đo một thứ không?" |
| báo | delta trên `oracle.rate` | median + tập task đỏ |
| dùng khi | nghi ngờ oracle tụt | định **trích median** |

`--compare` kiểm **hai** thứ rồi mới báo delta: `population.tasks_loaded`
(`run_bench.py:1826-1832`) và `population.task_set_digest` (`run_bench.py:1844-1854`,
trả `comparable: False` với lý do "two runs that ask different questions cannot be
differenced"). Nhắc "chỉ kiểm `tasks_loaded`" là sai — nó thiếu đúng cái kiểm có
giá nhất.

Điều đó **vẫn đúng** vì `--compare` không dùng để trích median. Nó cố ý không so
`harness.sha256`, không so red set: không phải việc của nó. Đừng "vá" nó bằng các
check của agreement guard rồi làm mất vai trò phát hiện hồi quy.

Chiều dương (`EXIT=0`). Cả hai artifact dưới đây đều mang
`sha256:e9410079…`; đó là harness **của chúng**, không phải harness hiện hành —
`run_bench.py` trong cây này đã khác, nên câu này không dùng từ "hiện hành":

```text
ps_run8_postfix.json     status=RAN score=1.0 cov=1.0 red=[]
bash_run5_postfix.json   status=RAN score=1.0 cov=1.0 red=[]
→ median 1.0, all_runs_agree: true, 34/34 binaries giống nhau từng size+mtime
```

Chiều âm — đúng cặp mà §7.0.1 nêu, và nó **từ chối**:

```text
[FAIL] every run records WHICH binaries it measured -- no `agent.binaries` in: …
[FAIL] measured binaries identical across runs -- not comparable
[FAIL] red-task SETS identical (equal scores are not agreement)
       run1.json->['WA06-CODEINTEL-01']; ps_run1_powershell_dirty.json->['WA07-RESEARCH-01']
REFUSED: 3/11 check(s) failed. These runs may not be averaged.        EXIT=1
```

Hai run đó **cùng điểm** và vẫn bị từ chối, vì chúng đỏ ở hai task khác nhau.
Đó là toàn bộ lý do file này tồn tại.

---

## §7.2 Pinned run manifest (`parity_manifest`)

Roadmap P7.1 (`docs/roadmap/WIND_AGENT_V2.md:421-427`) đòi mọi run ghi **pinned
run manifest** trước khi ai dám nói "parity". Đây là phần đã có trong cây:
`evaluation/bench/manifest.py`, gọi từ `run_bench.py` và ghi vào
`report["parity_manifest"]`.

### Ba cách ghi bị cấm

Một trường **không xác định** phải ghi `UNKNOWN` **kèm impact**. Ba cách gì sau
bị cấm tuyệt đối, và cả ba đều đọc ra là một thứ khác:

| Ghi thế này | Đọc ra là gì | Vì sao sai |
|---|---|---|
| **bỏ hẳn key** | "quên ghi" | Không phân biệt được với việc ai đó lỡ quên |
| **`null`** | "không có giá trị" | Giống hệt một lần đo thật mà ra rỗng |
| **`0`** | "đo được 0" | Giống hệt một lần đo thật ra 0 |

Cái thứ ba là lý do repo này phân biệt *0 rỗng* với *0 thật* ở khắp nơi: một
manifest là nơi dễ mất phân biệt đó nhất. Vì vậy giá trị `DECLARED` **không** mang
key `impact` — nó không có gì để kể, và một `null` ở đó sẽ viết sai thứ mà
sentinel kia cấm.

### Ba mức phân loại

Mỗi trường mang một phân loại quyết định nó ảnh hưởng thế nào tới tính
được-so-sánh:

- `BLOCKING` — khác nhau, hoặc `UNKNOWN` ở **một bên**, thì **không** được
  so. (dataset SHA, task IDs, target repo SHA, oracle version)
- `LIMITING` — khác nhau, hoặc `UNKNOWN` ở một bên, thì **vẫn so được** nhưng
  phải nêu tên trường: một giới hạn được nói ra tường minh.
- `DESCRIPTIVE` — không bao giờ chặn. `timestamp` khác nhau ở **mọi** cặp; chặn
  nó nghĩa là mọi cặp đều không so được và hàm so bị tắt.

### UNKNOWN một bên ≠ UNKNOWN hai bên

Đây là ranh giới quan trọng nhất, và nó là lý do `compare_manifests()` tách hai
trường riêng:

- **UNKNOWN ở một bên** → không so được được. Một bên chứng minh được điều kiện,
  bên kia không — đó là thiếu bằng chứng, không phải sự đồng thuận.
- **UNKNOWN ở cả hai bên** → *lỗ hổng của bộ đo*, không phải khác biệt giữa hai
  run. Nó không chặn, nhưng vẫn được báo ra.

Gộp hai cái này lại thì một lần từ chối **đúng** và một **bug** sẽ cho ra kết
quả giống hệt nhau — đúng hình dạng "0 rỗng bị đọc thành 0 thật".

### `config_digest` không lúc nào là con số bịa

Digest được tính trên toàn bộ điều kiện đã ghi, và **bị giữ lại thành UNKNOWN nếu
bất kỳ trường nào còn UNKNOWN**. Một digest tính trên tập "đã biết" sẽ đụng nhau
đúng vào lúc hai run khác nhau ở đúng những thứ không ai ghi lại — cùng điểm mù
mà `harness.sha256` có (xem §7.1: nó chỉ hash `run_bench.py`).

### `--mode` và `--parity-against` **không phải** `--compare`

| | `--compare` | `--parity-against` | `--mode` |
|---|---|---|---|
| hỏi | "oracle có hồi quy so với baseline không?" | "hai run này có được phép trừ nhau không?" | "run này phục vụ so sánh nào?" |
| ghi | `report["comparison"]`, có delta | `report["parity"]`, không có delta | `report["mode"]` |
| từ chối vì | `tasks_loaded` / `task_set_digest` lệch | trường BLOCKING lệch hoặc UNKNOWN | — |

`--compare` **cố ý không** bị mở rộng; §7.1 nói rõ điều đó. `compare()` giữ
nguyên byte-for-byte, và `check_manifest_contract.py` kiểm điều đó.

`--mode` **bắt buộc khi và chỉ khi** run thực sự đo agent
(`agent.status not in (None, "NOT_RUN")`) — cùng cách `--arm` bắt buộc vậy. Một
run oracle thuần dùng `--no-arm` vẫn hợp lệ và không cần `--mode`; đó là lý do
dòng CI `run_bench.py --no-arm` vẫn xanh.

Mode `C` bắt buộc có `--budget-per-task-usd`. Cờ này **mặc định `None`, không
mặc định một con số**: roadmap gọi $0.05/task và $0.10/task là "candidate
thresholds" mà owner phải ghim **trước** run (`:413`), và một mặc định số sẽ cho
phép chọn ngưỡng *sau khi đã thấy điểm* — đúng thứ mà một so sánh theo chi phí
không được phép.

### Guard

```text
PYTHONIOENCODING=utf-8 python evaluation/bench/runner/check_manifest_contract.py
PYTHONIOENCODING=utf-8 python evidence/p7/mutation_check.py
```

`check_manifest_contract.py` kiểm **cả hai chiều** cho mỗi luật: lần phải đỏ và
lần phải xanh. Một luật chỉ có chiều đỏ không phân biệt được "check chạy đúng" với
"check từ chối tất cả" — và cái sau xanh vĩnh viễn trong CI. Check cuối là
**wiring check**: nó chạy harness thật rồi đọc JSON thật, vì `manifest.py` có thể
hoàn hảo, unit-test đầy đủ, mà chưa từng được gọi.

`mutation_check.py` bẻ 9 chỗ một, mỗi lần đòi guard đỏ, rồi khôi phục. Chỉ thấy
check xanh thì không phải bằng chứng nó biết đỏ.

### Đo được rồi (2026-10-05, `evidence/p7/`)

Oracle-only run: **23/23 trường có mặt**, **7 DECLARED / 16 UNKNOWN**, không có
`null` trần nào. `--parity-against` với `ps_run17_arm.json` (artifact không có
`parity_manifest`) trả về từ chối có lý do, không crash.

**Các artifact cũ sẽ bị chính guard này từ chối, và đó là hành vi đúng.** Mọi run
trước `ps_run8_postfix` đều thiếu trường `agent.binaries`, nên `check_run_agreement.py`
trả `EXIT=1` với `no 'agent.binaries' in: …`. Một trường vắng mặt phải đọc thành
*vắng mặt*, không được đọc thành *đồng ý* — artifact sinh ra trước khi bộ đo tồn
tại thì không thể tự chứng minh nó đo cái gì. Chạy lại để có artifact mới, đừng
vá tay.

Hệ quả thực tế: **các cột bảng ở §7.0 và §7.0.1 không còn kiểm được bằng script
này** nữa. Chúng vẫn đúng về mặt lịch sử, và bằng chứng gốc vẫn nằm trong repo,
nhưng phải đọc tay. Đừng gọi chúng là "đã qua agreement check".

**Trường `binaries` không phải trang trí — nó bắt được thứ hash không bắt được.**
`harness.sha256` chỉ hash `run_bench.py`, nên nó **không đổi** khi binary đo được
rebuild: `ps_run2` (trước vá) và `ps_run5` (sau vá) mang cùng một `sha256`, cùng
`digest`, cùng `coverage`, cùng `kind`, cùng `score`, và khác nhau **duy nhất** ở
chỗ đã chạy. Kiểm chứng bằng cách sửa `binaries[0].size` của một bản sao ngoài repo
rồi đưa vào đối chiếu:

```text
[ok  ] every run records WHICH binaries it measured -- 34 target(s) recorded
[FAIL] measured binaries identical across runs -- runs executed different binaries; they may not be averaged
REFUSED: 1/11 check(s) failed                                                     EXIT=1
```

`score` vẫn `1.0`, `red` vẫn `[]`, `harness.sha256` vẫn khớp — và vẫn bị từ chối vì
**một** byte khác ở `size` của một binary trong 34. Đó là lý do trường này tồn tại.

### 7.0.3 Ba run sau khi vá — và dòng đối chứng **không** chứng minh nhân quả

| | `ps_run8_postfix` | `bash_run5_postfix` | `bash_run3_system32forced` |
|---|---|---|---|
| shell / PATH | PowerShell | Git Bash, mặc định | Git Bash, **ép** System32 lên đầu |
| `score` | 1.0 | 1.0 | 1.0 |
| `coverage` | 1.0 | 1.0 | 1.0 |
| `task_errors` | 0 | 0 | 0 |
| `selfcheck_problems` | `[]` | `[]` | `[]` |
| `agent.binaries` | 34 | 34 | 34 |
| `harness.sha256` | `e9410079…` | `e9410079…` | `e6dddaca…` |
| `task_set_digest` | `008e873c…` | `008e873c…` | `008e873c…` |
| `duration_ms` | 451 082 | 450 246 | 450 964 |
| `exit` | 0 | 0 | 0 |

Hai cột đầu là cặp mà `check_run_agreement.py` chấp nhận (11/11, `EXIT=0`). Cột thứ
ba chạy trên harness `e6dddaca…` — trước khi thêm selfcheck cho `binaries` — nên
**không** đem trộn với hai cột kia; guard sẽ từ chối, đúng như nó phải làm. Cột đó
giữ lại vì nó là dòng đối chứng PATH, và đó là lý do duy nhất nó còn ở đây.

Ba run liên tiếp, **không chồng lấn** theo `started_at`/`finished_at`.

**Dòng thứ ba không làm được việc tôi giao cho nó, và tôi ghi đúng như vậy.** Tôi
thêm nó với kỳ vọng nó sẽ chứng minh *"ép `System32` lên đầu PATH là đủ"* — biến
tương quan thành nhân quả. Nó cho ra `1.0`, giống hệt hai dòng kia. Sau khi vá,
`1.0` **bất biến với PATH**, nên dòng ép và dòng mặc định không phân biệt được nhau
và dòng đối chứng **vô dụng** cho câu hỏi nhân quả. Giá trị thật của nó là
**phủ định**: nó loại bỏ giả thuyết "vá xong, chỉ cần cứu PATH là xong".

Một dòng đối chứng *phân biệt được* thì phải đo lại trên code **trước** khi vá.
Thứ tự đo sai thì dòng đối chứng không chỉ vô dùng — nó **có vẻ** như đã có bằng
chứng, và đó mới là nguy hiểm.

Cơ chế thì đã kiểm chứng trực tiếp, không suy đoán:

```text
$ grep -ac "msys-2.0.dll" /usr/bin/whoami.exe       → 1   (33 887 byte)
$ grep -ac "msys-2.0.dll" /c/Windows/System32/whoami.exe → 0   (98 304 byte)
```

Bản MSYS2 phải import DLL từ chính thư mục nó — nằm ngoài bề mặt đọc AppContainer
được cấp — nên loader hỏng (`0xC0000142`). Bản `System32` không chứa chuỗi đó.

**Nguồn gốc `zz_probe_tmp`:** một sub-agent trong workflow verify đã tạo file
scratch `tests/zz_probe_tmp.rs`, cargo build nó thành
`target/debug/deps/zz_probe_tmp-f132fcb1593c5cf7.exe`, rồi file `.rs` bị xoá —
**nhưng `.exe`/`.d`/`.pdb` còn nằm trong `target/debug/deps/`**. Runner dò target
bằng depfile stem (`adapters_runner.py:193-217`) và **không** kiểm tra source còn
tồn tại, nên target chết vẫn được tính: **35 target thay vì 34**, làm dịch lát
cắt và đẩy task đỏ sang `WA07-RESEARCH-01`.

> **Số 35 và số 34 là prose, không phải số đo.** Không artifact nào trong
> `evidence/bench_phase1/` có trường đếm target, nên con số này **không tái dẫn
> được** từ bằng chứng đã lưu — kể cả sau khi vá. Từ `ps_run6` trở đi,
> `adapters_runner.py` ghi `agent.binaries` (tên `.exe`, `size`, `mtime_ns` cho
> từng target đã chạy) và `run_bench.py` mang nó vào baseline, nên lát cắt
> **tự kiểm được** thay vì phải tin lời kể.

> **Đã sửa 2026-10-04.** `adapters_targets()` giờ nhận `repo_root` và bỏ qua
> target mà file test đã bị xoá: một target tích hợp luôn tên nguồn của nó trong
> depfile (`tests\<name>.rs`), nên chỉ cần kiểm file đó còn không. Lib/bench/example
> target không xuất hiện dưới `tests\` và **luôn được giữ**. Nếu không tìm được thư
> mục nguồn thì **giữ tất cả** — bỏ target theo phỏng đoán còn tệ hơn. Và mỗi lần bỏ
> đều `log()` ra stderr, không bao giờ lặng lẽ.
>
> Có test hồi quy: [`check_target_discovery.py`](runner/check_target_discovery.py),
> chứng minh **cả hai chiều** trên fixture tạm (không đụng `target/deps` thật) —
> target sống thì giữ, target chết thì bỏ, và không resolve được thì fail-safe giữ
> hết. `python evaluation/bench/runner/check_target_discovery.py` → `EXIT=0`.
>
> **Guard staleness cũng đã được test, và nó từng quá rộng.** Bản đầu so mọi binary
> với `.rs` mới nhất trong **cả crate**, nên một sửa `windows_sandbox.rs` — file mà
> depfile của `p21_acceptance` chứng minh là nó **không** link — vẫn làm
> `p21_acceptance` bị coi là stale và bắt rebuild 34 target cho mỗi lần sửa comment.
> Nhưng chỉ dựa vào depfile thì tệ hơn theo chiều ngược lại: cargo **không** ghi
> `src/` vào depfile của target tích hợp (`grep -l "wind-adapters/src" target/debug/deps/*.d`
> → rỗng), nên sửa `src/` sẽ không vô hiệu hoá gì cả.
>
> Vì vậy bound có **hai phạm vi**: `src/` + manifest là phần dùng chung (mọi
> integration test đều link crate), depfile riêng của target là phần theo từng
> target. `staleness_bound()` tách riêng để **test được** — một guard chỉ chạy được
> bằng cách chạy cả benchmark thì không ai chạy nổi. Sáu assertion trong
> `check_staleness()` phủ: sửa `src/` → stale; sửa test của chính target → stale
> (**scope phải đúng là `"own depfile"`**, nếu không thì assertion số 1 có thể xanh
> vì lý do khác); **test của sibling mới hơn thì KHÔNG stale** — đây chính là cái
> bản cũ làm sai; depfile không đọc được → rơi về bound cả crate, **chặt hơn chứ
> không lỏng hơn**; `depfile_sources` trả `None` chứ không `[]` (`[]` sẽ đọc thành
> "không phụ thuộc gì").
>
> **Đã kiểm chứng bằng mutation, không chỉ bằng đường xanh.** Tắt nhánh own-depfile
> → đúng 1 check đỏ. Tắt hẳn bộ lọc dead-target → đúng 2 check đỏ. Một vòng verify
> độc lập chạy thêm 2 mutation nữa (bỏ crate-wide fallback; cho `newest_shared_input`
> bỏ qua `src/`) và cả hai đều đỏ. 11 assertion, tất cả xanh khi nguyên vẹn.
>
> **Hãy thành thật về cách khôi phục được kiểm chứng đến đâu.** Tôi khôi phục bằng
> cách so **md5** (`3320008d…`), không theo `mv` — vì `mv` giữ mtime nên một lần
> khôi phục âm thầm sẽ không bị phát hiện. Nhưng con số md5 đó **không còn là md5
> hiện tại**: sau khi khôi phục tôi còn sửa hợp lệ (thêm `"binaries"` vào verdict
> dict, sửa 3 trích dẫn sai), nên giá trị bây giờ là `e67855b8…`. Verdict verify
> phản biện rằng tôi đưa nhầm hash cũ vào kỳ vọng — đúng, và đó là lỗi của kỳ vọng,
> không phải của file.
>
> Điểm hở thật, chưa đóng được: **hai file này chưa được commit** (`??` trong
> `git status`), nên không có baseline nào để diff và `git diff` im lặng chứ không
> phải vì sạch. Muốn có diff đáng tin thì phải commit trước, rồi mutation mới có
> thể được chứng minh bằng git chứ không chỉ bằng hash tay.
>
> **Hãy thành thật về độ mạnh của cái này:** trên cây thật guard **đang bất hoạt**.
> `zz_probe_tmp` chỉ còn `.exp`/`.lib`/`.pdb`; `.d` và `.exe` đã bị dọn tay, nên
> `adapters_targets` trả về 34 **có** lẫn **không** guard — tập hợp trừ rỗng. Nói
> cách khác, guard đang canh một điều kiện đã được dọn thủ công, và độ đúng của nó
> hiện chỉ dựa vào fixture tạm. Không có CI nào chạy `check_target_discovery.py`
> (`ci.yml:266-273` chỉ nối bốn guard khác), nên một hồi quy ở đây sẽ không ai thấy.

### 7.0.2 `X` **không phải một số** — nó là hàm của hai điều kiện đã biết (lịch sử, trước khi vá)

Sau khi dọn rác và chạy lại, ba cấu hình cho ba kết quả **khác nhau về bản chất**:

| Cấu hình | `score` | Task đỏ | Artifact |
|---|---|---|---|
| Git Bash, 34 target | `0.969697` | `WA06-CODEINTEL-01` | [`run1.json`](../../evidence/bench_phase1/run1.json) |
| PowerShell, 35 target (**rác build**) | `0.969697` | `WA07-RESEARCH-01` | [`ps_run1_powershell_dirty.json`](../../evidence/bench_phase1/ps_run1_powershell_dirty.json) |
| **PowerShell, 34 target (sạch) ×3** | **`1.0`** | **không** | [`ps_run2`](../../evidence/bench_phase1/ps_run2.json) · [`ps_run3`](../../evidence/bench_phase1/ps_run3.json) · [`ps_run4`](../../evidence/bench_phase1/ps_run4.json) |

Cùng `harness.sha256 = 746e371b…`, cùng `task_set_digest = 008e873c…`, cùng
`oracle.rate = 1.0`, cùng `exit 0`, `selfcheck_problems: []` — **khác nhau chỉ ở
hai điều kiện**: shell đã gọi `cargo`, và có rác build hay không.

**Vì sao `1.0` là phép đo trung thực chứ không phải "chọn môi trường cho xanh":**
test `appcontainer_token_has_no_network_capability_sids` viết ra ý định là *"token
AppContainer không có SID capability mạng riêng tư"* — nó chạy `whoami /groups` rồi
tìm `S-1-15-3-`. Dưới Git Bash, `whoami` resolve ra bản MSYS2 của Git for Windows,
bản đó **không load nổi** trong AppContainer ⇒ test chết **trước khi tới assertion**,
nó đỏ vì lý do không liên quan gì tới mạng. Dưới PowerShell, `whoami` là bản
Windows thật, assertion chạy đúng và **pass**. Tức chỉ có một trong hai cấu hình thực
sự kiểm tra thứ mà test nói nó kiểm. Nói cách khác: dưới Git Bash đây là **âm giả**
— báo hỏng khi không có hỏng — chứ không phải báo xanh giả.

**Còn nếu chấp nhận luôn `1.0` thì phải nói rõ điều kiện**, vì nó không tự động đúng:
`scripts/test.ps1` chạy qua PowerShell nên đã đúng sẵn; chỉ những lần **tôi tự gọi
binary từ Git Bash** mới dính. Và cả điều kiện thứ hai — dọn rác — cũng là việc phải
làm, không phải trùng hợp. Không có nó thì target chết vẫn vào mẫu số.

> **`X = 1.0` KHÔNG phải mục tiêu 80% của người dùng.** Nó nghĩa là 34 test target
> của `wind-adapters` đều xanh. Mục tiêu đó là **chất lượng model** trên benchmark —
> khác câu hỏi, khác mẫu số. `X` không trả lời được, và `X` có tiệm cận 1.0 bao nhiêu
> thì cũng không.

Ba lần chạy ở §7.0 **không** phải ba phép đo độc lập về điều tất định: cả ba đều đỏ ở
**cùng một** assert (`WA06-CODEINTEL-01`, xem §6.1). Ba lần chạy ở mục này mạnh hơn
một chút — chúng không thỏa hiệp gì, **không có task đỏ nào** để mẫu đồng thuận.

**Và đừng suy ra ngược lại rằng fail đó tất định** — đó là lỗi suy luận tôi đã
mắc một lần trong lúc viết chính mục này. `evidence/recheck/run1` và `run3`
ghi `windows_sandbox` **`PASS`, exit 0** trên **cùng binary** lúc 13:46 và
14:20. Ba run ở đây đều đỏ lúc 14:32 trở đi. Ba số bằng nhau **không** có nghĩa
đây là giá trị ổn định — chỉ có nghĩa là **cửa sổ thời gian đó** đang đỏ.

> **Vì vậy đọc `X = 0.969697` đúng cách:** đây là **một ảnh chụp** của một lát
> cắt phụ thuộc trạng thái, trong một khoảng thời gian mà lát đó đang đỏ. Nếu
> chạy lại đúng lúc 13:46 thì median sẽ là `1.0`. Median 3 lần bảo vệ khỏi
> **ba run lệch nhau**; nó **không** bảo vệ khỏi một hệ thống đang đỏ đúng một
> lúc rồi xanh. Sự khác biệt đó không nằm trong con số, nên phải nói ra.

| | median 3 run | flake 1 trên 34 target |
|---|---|---|
| `median 3` chặn được | ba lần chạy lệch nhau → median sai | **không** |
| flake chặn được | — | không guard nào ở tầng harness chặn được (§7.4) |

Đây là hạn chế thật của `X` như một baseline đóng pin, và lý do nó phải được
đọc cùng §6.1 chứ không được đọc một mình.

### 7.1 Đối chiếu với P0.7 — khớp tuyệt đối

Gộp 33 file evidence:

```text
34 cargo target, 317 pass / 1 fail / 1 ignored, 0 unmeasured
```

`docs/roadmap/CURRENT_STATE.md:66,98` và `WIND_AGENT_V2.md:130` ghi ground truth
P0.7 cho `cargo test -p wind-adapters` là:

```text
35 dòng "test result:" = 34 test binary + Doc-tests
317 pass / 1 fail / 1 ignored          exit 101
```

Khớp **từng con số**: 317 / 1 / 1.

Về 34 vs 35: P0.7 đếm 35 dòng `test result:` vì cargo còn chạy thêm target
doc-test. Runner này chỉ đếm **34 test binary**, không chạy doc-test. Mọi
doc-fence trong crate đều là ```` ```text ```` (ví dụ `src/agent/planner.rs:5`),
rustdoc không biên dịch fence `text` thành test — nên doc-test đóng góp 0 test
và 34 binary đã chứa toàn bộ tổng. Vì vậy hai con số so sánh được, và sự khớp
không phải ngẫu nhiên.

### 7.2 Fail duy nhất

`windows_sandbox::appcontainer_token_has_no_network_capability_sids` — xem §6.1.
Lỗi môi trường `STATUS_DLL_INIT_FAILED` (`0xC0000142`), và P0.7 cũng ghi fail lẻ
này là lỗi S6 môi trường. Vì vậy `score = 32/33 = 0.969697` phản ánh **một**
target đỏ trên 34, không phải hồi quy code.

> **Đừng đọc "tất định" vào đây** — và đây là chỗ tôi từng ghi sai. 48 lần gọi
> liên tiếp đều đỏ trong một khoảng thời gian, nhưng
> [`evidence/recheck/run1/WA06-CODEINTEL-01.json`](../../evidence/recheck/run1/WA06-CODEINTEL-01.json)
> và `run3/…` ghi cùng target đó **xanh**, 6 pass / 0 fail, exit 0, trên **cùng
> binary**. Ba lần chạy cho ra cùng một số là vì chúng lấy mẫu **cùng một trạng
> thái trong cùng một cửa sổ thời gian**, không phải vì fail mang tính tất định.
> Suy ra ngược lại cũng sai: không tái lập được hôm nay không phủ nhận nó từng
> xanh. Chi tiết hai chiều ở §6.1.

> **Vì sao 32/33 mà không phải 33/34.** Mẫu số là **task** (33), không phải target
> (34): `WA06-CODEINTEL-01` được chia lát đúng một target (`windows_sandbox`) và
> nó đỏ, nên task đó fail. Task `WA01-ADAPTER-01` mang **hai** target
> (`p21_acceptance` + `context_evidence`) và cả hai đều xanh nên task đó pass.
> Tổng cộng: 32 task xanh / 33 task, và 33 target xanh trên 34.

### 7.3 Ý nghĩa từng trường

| Trường | Nghĩa |
|---|---|
| `agent.score` | local deterministic pass rate — **không phải số model** |
| `agent.provider_calls_made` | Số task có verdict parse được. **Không phải số lần gọi provider** — không có provider call nào |
| `agent.status` | `RAN` / `ERRORED` / `NOT_RUN` |
| `agent.task_errors` | Task lỗi; score chỉ phủ các task đã hoàn tất |

> **Cảnh báo đặc biệt về `provider_calls_made`.** Tên trường này **không đúng**
> khi dùng runner này: nó đếm *verdict đã parse*, không đếm *lần gọi provider*,
> vì ở đây không có provider nào được gọi. Đọc nó là "số task đo được".

> **Cũng đừng so `0.969697` với `oracle.rate = 1.0`.** Một là tỉ lệ task qua
> binary test, một là tỉ lệ check coherence của fixture. Khác mẫu số, khác
> đối tượng, không so sánh được.

### 7.4 Harness không chứng minh được runner có đo thật

Đọc mục này **trước khi** tin bất kỳ `score` nào mà runner này phát ra — kể cả số
trong chính file này.

Đo được trực tiếp. Một runner chỉ gồm:

```python
sys.stdout.write(json.dumps({"passed": True, "score_kind": "local_deterministic_pass_rate",
                             "is_model_measurement": False, "reason": "stub"}))
```

cho ra:

| Trường | Giá trị |
|---|---|
| `status` | `RAN` |
| `score` | **`1.0`** |
| `coverage` | **`1.0`** |
| `provider_calls_made` | `33` |
| `verdict.code` | `MEASURED` |
| `selfcheck_problems` | `[]` |
| `duration_ms` | **1910** |

Một lần chạy thật mất **450–750 s** — riêng `p21_acceptance` đã 182 s theo §4.2.
Chênh lệch hai trăm lần, và không một chốt nào trong `run_bench.py` nhìn thấy.

**Chốt `coverage` không bắt được**, vốn là điều dễ tưởng nhất: 33/33 verdict đều
parse được nên coverage **đúng** bằng 1,0. Đó là hệ quả trực tiếp của việc nó
đo *tỉ lệ verdict parse được*, chứ không đo *việc đo có thật hay không*.

Đây là **giới hạn cấu trúc, không phải một con số cấu hình sai**. Harness là hộp
đen: nó đọc `{"passed": bool}` và tin. Nó không thể biết quy trình bên trong runner
đã chạy hay chưa từng gọi `cargo`.

**Cách phòng vệ đúng, và cách đã dùng:**

1. **Tin provenance của runner, không tin `score`.** `adapters_runner.py` ghi
   **một file JSON cho mỗi task** vào `--evidence-dir`. Một runner không làm việc
   thì không có file nào. 33 file là bằng chứng; `score = 1.0` thì không.
2. **Chấm phía host.** `agent_runner.py` — dùng cho nhánh model — không để model
   tự khai `passed`: nó trả về **định danh** tìm được, còn `grade()` so với fixture
   mà agent không có đường tới (`FORBIDDEN_PREFIXES`). Cùng một bài toán, giải ở
   chỗ mà đối tượng bị đo không với tới.
3. **Đừng thêm sàn thời gian vào harness.** Rất dễ, và rất sai: một suite thật nào
   đó chạy nhanh sẽ bị nuốt, và khi đó ta lại gắn nhãn "0 rỗng" cho một lần chạy
   thật — đúng cái lỗi mà chốt `coverage` sinh ra để chống.

> **Sống sót từ lần này:** `score = 1.0` từ một stub là **bằng chứng rằng stub
> tồn tại**, không phải bằng chứng rằng crate xanh. Hai thứ đó nhìn giống nhau
> trong `baseline.json`. Chỉ `duration_ms` và thư mục `evidence/` phân biệt được.

---

## 8. Điều này không làm

1. **Không đo chất lượng model.** Không có provider call nào.
2. **Không đo capability của từng task.** Đó là 33 capability khác nhau; runner
   chỉ đo crate hạ tầng `wind-adapters`.
3. **Không build.** Runner không bao giờ gọi `cargo`. Nếu chưa có binary thì
   báo lỗi, không tự build — build lock thuộc tiến trình khác.
4. **Không chạy `cargo test`.** Chạy binary có sẵn trong `target/debug/deps/`.
5. **Không sinh `BASELINE.json` cấp gốc.** P1.5 vẫn mở và cần một người được
   phép chạy cargo.

---

## 9. Nếu muốn mở rộng

| Muốn làm | Sửa ở đâu |
|---|---|
| Đổi cách chia lát cắt | `plan_partition` |
| Đo thêm crate khác | `adapters_targets` + `newest_crate_input` (đang hardcode `wind-adapters`) |
| Đưa stdout về có nhãn khác | khối `EMISSION` trong `main()` của `runner/adapters_runner.py:717` |
| Chạy cả crate trong một lần | bỏ qua `--agent-cmd`, chạy `cargo test -p wind-adapters` trực tiếp |
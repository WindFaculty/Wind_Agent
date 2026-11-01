# `evaluation/bench/` — harness benchmark WindAgent

Thư mục này chứa bộ đo của Phase 1 trong
[roadmap V2 §Phase 1](../../docs/roadmap/WIND_AGENT_V2.md). Mục tiêu của
roadmap là `Current WindAgent baseline = X`; **X hiện chưa có** và README này không
tạo ra nó. Điều duy nhất README này làm là mô tả đúng cái đo được, cái không đo
được, và lệnh nào tái lập được phép đo nào.

`--behavioral-oracle` chạy Rust và chọn 31 VALID task source-QA từ 33 fixture.
Đường coherence mặc định vẫn kiểm cả 33 fixture; phải đọc scope của từng artifact.

---

## 1. Ba lớp phép đo — không được trộn

Ba lớp dưới đây là **ba phép đo khác nhau**, khác cả câu hỏi lẫn đơn vị đo. Chúng
cùng nằm trong `run_bench.py` nhưng đọc `oracle.*` và `agent.*` riêng biệt.

| Lớp | Bật bằng | Đo cái gì | Đơn vị / mẫu số | Chạy Rust? |
|---|---|---|---|---|
| **A. Coherence tài liệu** | mặc định | `task.toml` và `oracle.json` của chính nó có thống nhất không | tỉ lệ **check gate** đạt / tổng check gate | Không |
| **B. Behavioral preflight** | `--behavioral-oracle` | Mỗi câu trả lời có **thật trong Rust** không, và hành vi được claim có **thật** không | số task `tasks_passed / tasks_total` | **Có** (`cargo test`) |
| **C. Baseline runtime thật** | `--agent-cmd` + `--arm` + `--mode` | `wind.exe` có trả lời đúng câu hỏi không, qua chính runtime | **solved / toàn bộ VALID task**, chỉ tính khi verdict coverage = 1.0 | Có (qua `wind.exe`) |

`run_bench.py` tự khai phạm vi lớp A ngay trong artifact
(`oracle.scope`, `run_bench.py:2503-2506`):

```text
document coherence between task.toml and its oracle.json; this does NOT execute the Rust
and is not a behavioural pass rate
```

Lớp B tự khai phạm vi ở `source_qa.py:215`:

```text
source identifier QA: source attestation plus executable Rust behavior probes;
not code-repair or real-editor acceptance
```

**Không lớp nào thay lớp nào.** Xanh ở A là tiền đề để tin số của C; xanh ở B là
tiền đề để tin rằng fixture hỏi về thứ có thật. Cả hai đều **không phải** số chất
lượng model.

---

## 2. Quần thể: 33 fixture, 31 được chấm

`evaluation/tasks/` có **33** thư mục fixture (33 `task.toml` + 33 `oracle.json`).
`run_bench.py` **phân loại trước, nạp sau**; khi bật `--behavioral-oracle`,
classifier source-QA tạo partition sau (stage 1b, `run_bench.py:2401`):

```text
discovered 33 → valid 31 → excluded 2 (INVALID_TASK)
```

Hai task bị loại là quyết định **chốt trước khi nhìn bất kỳ kết quả model nào**, khai
ngay trong `source_qa.py:106-109` (`INVALID`), kèm pin `task_id` + digest
(`INVALID_TASK_PINS`, `:110-113`):

| Domain | Vì sao loại |
|---|---|
| `codeintel` | Prompt hỏi symbol-identity revalidation; implementation `revalidate` chỉ xử lý source revision của `GenericFact` (`domain/generic/retrieval.rs`) |
| `promotion` | Prompt khẳng định auto-rollback sau hành vi hồi quy hậu promotion; `PROMOTED`/`ROLLED_BACK` và đường observation-window không tồn tại |

**Corpus eligibility là 31/33**, còn gate verdict coverage yêu cầu **31/31 VALID**
(`tasks-source-qa.manifest.json`, trường `coverage_note`). Số 31 là mẫu số hợp lệ;
33 là số fixture tồn tại. Hai số này không so được, và 33/33 không được báo.

Nếu một task bị loại mà digest của nó đổi, `classify_invalid()`
(`source_qa.py:126-140`) **ném lỗi** thay vì âm thầm dùng lại disposition cũ.

---

## 3. CLI thật của `run_bench.py`

```text
rtk proxy python evaluation/bench/run_bench.py --no-arm --out evidence/bench-coherence.json
```

Yêu cầu: Python ≥ 3.11 (stdlib `tomllib`), không thư viện ngoài. Dùng
`.venv\Scripts\python.exe` nếu muốn khớp môi trường CI (`uv run --locked`).

| Cờ | Tác dụng |
|---|---|
| `--repo-root <dir>` | Ghi đè repo root (dò từ vị trí file khi bỏ trống) |
| `--tasks-dir <dir>` | Thư mục task (mặc định `evaluation/tasks`) |
| `--out <file>` | Ghi artifact JSON (mặc định `evaluation/bench/baseline.json`) |
| `--compare <file>` | So với baseline đã lưu → delta + noise floor |
| `--parity-against <file>` | Chỉ hỏi "có được phép lệch số với file này không", **không** tính delta |
| `--agent-cmd <cmd>` | Lệnh ngoài chạy 1 task (stage 3) |
| `--model`, `--provider` | Ghi vào báo cáo |
| `--workers <1..8>` | Số tiến trình task song song; **repeats vẫn tuần tự** |
| `--credential-env <NAME>` | **Tên** biến credential (không phải giá trị), mặc định `KIRAAI_API_KEY` |
| `--allow-key-file` | Cho phép fallback đọc key từ file (mặc định tắt) |
| `--arm <label>` | Nhãn arm thực nghiệm |
| `--no-arm` | Khai rõ run này **không** có arm (oracle-only self-test) |
| `--behavioral-oracle` | Chạy lớp B trước khi bất kỳ agent call nào |
| `--mode A\|B\|C` | So sánh parity nào mà run này phục vụ |
| `--budget-per-task-usd`, `--wall-time-cap-s` | Chỉ mode C; bỏ trống = UNKNOWN |

`--arm` và `--no-arm` là **bắt buộc, đúng một cái** (`run_bench.py:2367-2373`): một
run không tên arm thì sau này không phân biệt được với replicate của cùng điều kiện.

### Exit code

| Code | Nghĩa |
|---|---|
| `0` | Chạy được; oracle 100%; agent chạy thật **hoặc** `NOT_RUN` hợp lệ |
| `2` | `LOAD_FAILED` — fixture hỏng, không đọc được, hoặc thiếu `--arm`/`--no-arm` |
| `3` | `ORACLE_REGRESSION` — coherence < 1.0 hoặc behavioral fail; số agent đo sau vô nghĩa |
| `4` | `AGENT_FAILED` — agent suite chạy rồi lỗi |
| `5` | `HARNESS_SELFCHECK` — bằng chứng của chính lần chạy không đủ |
| `6` | `HARNESS_FAILURE` — **instrument** hỏng (fixture đã được admission duyệt lại không nạp được) |
| `7` | `NO_VALID_TASKS` — mọi fixture bị loại; không có quần thể để đo |

`6` và `7` tách riêng có chủ ý: `3` là "oracle hỏng", `7` là "corpus hỏng", `6` là
"đồ đo hỏng" — ba owner khác nhau, ba cách sửa khác nhau.

---

## 4. Lớp A — coherence của tài liệu

Không cần model, không cần key, không chạy Rust. Mỗi task đối chiếu `task.toml`
với `oracle.json` của chính nó.

| Loại | Ý nghĩa | Ảnh hưởng |
|---|---|---|
| `gate` | Cặp giá trị có mặt ở **cả hai** tài liệu, đường dẫn fixture có thật, crate resolve được, `task_id` khớp | Quyết định `oracle.rate` |
| `advisory` | Verdict mà scenario chờ mà oracle không viết ra ở đâu | Báo cáo, **không** chặn |

Chốt chặn lỗ hổng im lặng: `F1.gate_floor` yêu cầu mỗi task có **≥ 6** gate check
(`GATE_FLOOR_PER_TASK`, `run_bench.py:176`). Một domain không có nhánh trong
`domain_cross_checks()` chỉ chạy U1..U4 rồi trượt tới `coherent: true`; sàn 6 chặn
đúng trường hợp đó (nhánh thiếu tối đa 5 check).

**Số đo đã ghi trong artifact, không phải số tôi vừa chạy:**

| Artifact | Quần thể | gate | advisory | rate |
|---|---|---|---|---|
| `evaluation/bench/baseline.json` (2026-10-04, commit `d68a12a6`, dirty) | 33 | 255/255 | 50/50 | 1.0 |
| `evaluation/reports/p15/20261005T185422475629Z/oracle-preflight.json` | 31 | 241/241 | 47/47 | 1.0 |

`baseline.json` **không** có `population.splits`, `admission` hay `arm` — nó được sinh
trước khi stage 1b và split pin có mặt. Đọc nó như trạng thái hiện tại là sai; nó là
record lịch sử của lớp A trên quần thể 33. Với artifact hôm nay, xem
`oracle-preflight.json` của campaign P1.5.

---

## 5. Lớp B — behavioral preflight (chạy Rust thật)

`--behavioral-oracle` gọi `source_qa.run()` (`run_bench.py:2515-2525`) **sau khi**
coherence đã 100%, và **trước** khi bất kỳ agent call nào nào. Với mỗi task:

1. **Attestation** (`source_qa.py:143-174`): mọi answer token phải tìm được trong
   `src/` của đúng các crate mà task khai. Không tìm thấy → `problems`, task fail.
2. **Probe Rust** (`:186-210`): `cargo test -p <pkg> --locked [--lib | --test <t>]
   <selector> -- --test-threads=1`, rồi parse output libtest thật:
   `passed = returncode == 0 AND có test khớp selector AND mọi test khớp đều ok`.
   **Suite rỗng không thể pass** — đây là chốt chặn rõ ràng.

Log của từng probe ghi cạnh artifact, tên file đánh số theo thứ tự chạy.

Kết quả đã ghi: campaign `20261005T185422475629Z` ghi
`oracle.behavioral.executed = true`, `version = source-qa-v2`,
`tasks_passed = 31 / tasks_total = 31`. Con số này **thuộc lớp B**, không thay số
agent, và không phải coding repair acceptance.

Điều kiện không được bỏ qua: nếu coherence fail, `behavioral` ghi
`{"executed": false, "reason": "coherence gate failed"}` và behavioral_ok = false →
agent suite không khởi động.

---

## 6. Lớp C — baseline runtime thật qua `wind.exe`

Đường này đi qua `run_p15_baseline.py`, không phải gọi `run_bench.py` trần.

### Instrument

`runner/runtime_runner.py` là `--agent-cmd`. Nó **không** reimplement gì:

- Gọi `target/debug/wind.exe --json run "<prompt>" --workspace <dir>`
  (`:479`), timeout 540s (`:99`).
- **Câu trả lời đọc từ state store của runtime**, không đọc stdout:
  `<workspace>/.wind/state/wind.db`, bảng `turn_messages`, `blocks_json`, và mọi
  truy vấn đều scope theo `turn_id` của chính lần chạy đó (`:701-747`).
- Chấm ở host trên fixture (`grade()`, `:837-893`): phải nói ra **toàn bộ** identifier
  mà task hỏi, so khớp **token nguyên** (`?<![a-z0-9])…(?![a-z0-9])`) và **không** nằm
  dưới phủ định (`_negated()`, `:821-834`).
- Turn `Failed` mà text có khớp vẫn bị hạ về FAIL (`not_a_solve()`, `:559-586`):
  turn không chạy tới cuối không phải một lần giải.

### Những cách một số như thế nói dối — và cách runner chặn

| Cách nói dối | Chặn bằng |
|---|---|
| Workspace chưa cấu hình, cần approval, bị cancel, report hỏng | `classify()` trả `measured=False` → `NON_MEASUREMENT_EXIT = 3`, **không** in gì ra stdout (`runtime_runner.py:602-671`, `:105`) |
| Đọc nhầm turn khác (mỗi turn `ordinal` reset về 0) | scope `turn_id`; có hàm `read_answer_unscoped()` chỉ tồn tại **để** contract test chứng minh va chạm này (`:750-783`) |
| Khai `is_model_measurement` bằng hằng cứng | Đọc từ `providers.toml` mà `wind` thật sự mở; provider `scripted` ⇒ **False** (`:901-965`) |
| Trộn tỉ lệ của runner này với runner khác | `score_kind = "runtime_path_pass_rate"`, **không phải** `local_deterministic_pass_rate` |

Biến môi trường điều khiển instrument (tất cả là **đường dẫn**, không phải secret):

| Biến | Tác dụng |
|---|---|
| `WIND_BENCH_PROVIDER_CONFIG` | Thay `providers.toml` trong workspace bằng profile live |
| `WIND_BENCH_POLICY_CONFIG` | Thay `policy.toml` bằng `config/policy.bench.toml` |
| `WIND_BENCH_SOURCE_QA` | `=1` ⇒ lấy `asked` từ contract `source_qa`, không từ `[scenarios].expected` |
| `WIND_BENCH_SCENARIO` | Scenario của scripted provider (mặc định `text-basic`) |

Credential **không** đi qua runner: profile live chứa `credential_ref = "env://NAME"`,
runner chỉ log **tên file**.

### Giao thức P1.5: ≥ 3 repeats pin + physical attempt coverage

`run_p15_baseline.py` không xuất baseline chỉ vì có một số đẹp. Một run chỉ được
promote khi qua các chốt chặn của `promote()`:

1. harness exit `0`;
2. `arm` khớp run được pin;
3. `task_set_digest` có mặt;
4. **coherence = 1.0**;
5. **behavioral pass đúng bằng** `tasks_loaded` (coherence-only không đủ để uỷ quyền đo);
6. `is_model_measurement is True` — dưới provider scripted, con số này mô tả **runtime
   path**, không phải model;
7. `coverage == 1.0` và `calls == loaded` (mẫu số là **task set**, không phải survivor);
8. **mỗi task** có `actual_model_request_count > 0` từ telemetry runtime
   (`request_metrics()`, `runtime_runner.py:1000-1030`; thiếu telemetry = `None`, **không**
   phải 0);
9. `score_kind` đúng instrument;
10. per-task verdict phủ **đúng** quần thể pin, và `score` khớp `solved/VALID` tính lại.

Harness phải tự ghi verdict `MEASURED` và không có `selfcheck_problems`.
Mỗi `rN.json` được giữ nguyên; `rN.process.json` ghi exit quan sát thật và hash
artifact. `load_run_artifact()` đối chiếu hash rồi ghép process evidence để tái
kiểm gate. Artifact thiếu receipt không được suy exit 0.

Turn Failed có terminal provider failure RATE_LIMIT/SERVICE_UNAVAILABLE/TIMEOUT/
TRANSPORT được telemetry chứng minh là BLOCKED_EXTERNAL, kể cả đã có text dở dang.
Attempt đã recover và agent budget failure vẫn được grading; không tự đổi lỗi
provider thành agent FAIL.

Thêm: `--repeats < 3` bị từ chối (`:595-596`), và chỉ instrument `runtime` được phép
với contract source-QA (`:597-598`).

Báo cáo tổng hợp (`summarise()`, `:430-520`) chỉ tính từ **outcome thô** từng task:

- `solved / n` mỗi run, kèm **Wilson 95%** mỗi run (`wilson()`, `:171-186`, `Z_95` hardcode).
- `pooled_wilson95 = null` — có chủ ý: lặp lại trên cùng task **không phải** Bernoulli
  độc lập.
- `run_rate_spread` / `run_rate_stdev`, và `all_runs_agree_on_task_set` tách riêng khỏi
  "rate ổn định": hai run cùng tỉ lệ nhưng khác task đỏ là hai sự kiện khác nhau.
- `identity_consistent`: nếu fingerprint (digest, harness sha256, binaries, model,
  provider, mode, workers, credential_env, arm) lệch nhau, mọi run bị loại khỏi tổng hợp.
- Mọi số ra đều nhãn `PRELIMINARY` với lý do ghi sẵn trong `why_preliminary`.

### Trạng thái hiện tại: **BLOCKED, chưa có baseline**

Campaign lịch sử KiraAI, `evaluation/reports/p15/20261005T185422475629Z/`:

| Trường | Giá trị |
|---|---|
| `preflight.json: status` | `READY_TO_MEASURE` (blockers rỗng, repeats 3, mode A, workers 1) |
| `oracle-preflight.json` | coherence 241/241, behavioral 31/31, splits pin `15/9/7` |
| `…-summary.json: baseline_accepted` | **`false`** |
| `…-summary.json: status` | **`BLOCKED`** |
| `refused_runs[0]` | harness exit 4; `coverage=0.967742` (30/31 verdict); `score` null; `WA01-HOST-01: no complete model measurement with actual requests` |

Đọc đúng: 30/31 là **partial**, nên `score = null` chứ không phải `0.968`. Không có
campaign nào tới được repeat 2–3 với cùng identity. **`X` vẫn là UNKNOWN.**

---

## 7. Từ chối khi lỗi, và khi cái chưa biết

### 0 thật vs 0 rỗng

| Tình huống | `agent.status` | `agent.score` | exit |
|---|---|---|---|
| Không có `--agent-cmd` | `NOT_RUN` | `null` | 0 |
| Có `--agent-cmd`, thiếu credential | `NOT_RUN` | `null` | 0 |
| Có `--agent-cmd`, được gọi N lần, **không** verdict nào đọc được | `NOT_RUN` + `provider_invocations > 0` ⇒ `AGENT_ERRORED` | `null` | **4** |
| Có key, provider thật, đủ verdict | `RAN` | số thật | 0 |
| Chỉ một phần task có verdict | `ERRORED` | `null` | 4 |
| **Oracle dưới 100% hoặc behavioral fail** | `NOT_RUN`, **agent không khởi động** | `null` | 3 |

`provider_calls_made` chỉ tăng **sau khi parse được verdict**
(`run_bench.py:1712`). Lời gọi chết không phải phép đo. Ba chốt cứng:

- `provider_calls_made == 0` ⇒ `score = None`, không bao giờ là `0.0` (`:1801-1809`).
- `provider_calls_made < tasks_loaded` ⇒ `score = None`, `status = ERRORED` (`:1811-1824`).
- `selfcheck` chặn từ phía bên kia: `NOT_RUN` mà có score, `executed` mà 0 call, hoặc
  score lệch mẫu số (`:1851-1984`).

### Trạng thái không biết được ghi là UNKNOWN, không phải null hay 0

`parity_manifest` (`:2669-2731`) không bỏ trống field nào. Ví dụ hai field **luôn**
UNKNOWN và nói rõ lý do: `target_repo_sha` (commit trong artifact là của chính harness,
không phải target-under-test) và `oracle_version` (`task_set_digest` đã gấp bytes
oracle nên oracle bị đổi là đổi digest).

Cờ cần đọc trước khi trích số:

- `agent.is_model_measurement = null` ⇒ runner **không nói** ⇒ **đừng** trích như số
  model (`_model_verdict()`, `:2157-2175` in ra `UNKNOWN -- the runner did not say`).
- `agent.score_kind` thiếu ⇒ harness chỉ gán fallback `"pass_rate"`.
- `agent.binaries` rỗng khi `score_kind = local_deterministic_pass_rate` ⇒ selfcheck
  đỏ: một runner báo pass rate mà không nói nó chạy file nào thì không so được với run nào.

---

## 8. Cách ly split

### Từ vựng do Rust sở hữu

`TASK_SPLITS = ("DEVELOPMENT", "REGRESSION", "HOLDOUT")` trong `run_bench.py:161` là
**mirror**, không phải nguồn thứ hai. Chủ sở hữu:
`evaluation/wind-evaluation/src/tasks/mod.rs` (`RUST_SPLIT_OWNER`, `:162`).
`runner/check_split_contract.py` chứng minh mirror đó bằng cách **cấy một variant
Rust** vào một bản copy trong temp rồi chứng minh parser và check đỏ (`:601-656`) — một
guard so tuple với chính nó sẽ không bao giờ đỏ.

Không case-folding, không alias. `"DEV"`, `"Development"`, `"development"`, `3` đều bị
từ chối (`load_tasks`, `:338-349`).

### Quy tắc gán và số đã kiểm

```text
h = int(sha256(task_id).hexdigest()[:8], 16) % 100
h <  60 -> DEVELOPMENT
h <  85 -> REGRESSION
h >= 85 -> HOLDOUT
```

Quy tắc chỉ đọc `task_id` — không đọc độ khó, domain, hay kết quả nào đã biết
(`SPLIT_BANDS`, `:501-505`; tham luận `:164-211`). Kết quả được ghi **nghĩa** vào
`task.toml` để thấy bằng diff một từ, thay vì tính lại sau lưng loader.

| Quần thể | DEVELOPMENT | REGRESSION | HOLDOUT | Tổng |
|---|---|---|---|---|
| Cây đã commit (33) | 16 | 10 | 7 | 33 |
| Subset source-QA (31, đã loại 2 INVALID) | 15 | 9 | 7 | 31 |

Hai hàng khớp nhau vì `codeintel` là DEVELOPMENT và `promotion` là REGRESSION — cùng
hai task mà subset loại. Cây đã commit được kiểm bằng
`check_committed_tree_matches_the_rule()` (`check_split_contract.py:659-729`), đếm
trực tiếp từ repository chứ không từ bản copy mà guard tự ghi đè.

### Pin trước khi tiêu, và phát hiện trôi

`population.splits` ghi `pinned_at`, `pin_drift`, `by_split` (số task + `task_ids` +
digest **riêng từng split**), và `declared_count_drift`. `verify_split_pin()`
(`run_bench.py:534-561`) băm lại bytes **ngay trước** lần gọi provider đầu tiên;
drift ⇒ agent không khởi động, vì không con số nào đo trên quần thể đã dịch chuyển là
gán được.

`declared_count_drift` là **ghi nhận, không gate**: `evolution/task.toml` khai bảng
`[splits]` đếm **scenario của crate**, không phải task set này, nên so chặt sẽ đỏ
vào dữ liệu đúng. Xóa dữ liệu để làm check xanh là điều mà các gate này sinh ra để
chặn.

### HOLDOUT không dùng để tuning

Roadmap giữ HOLDOUT cho release evaluation, parity campaign và kiểm overfitting.
`ci_tiers.py` vì thế khai smoke/nightly là **oracle-only** (không chạy agent, không
credential) nhưng vẫn cho phép cả ba split xuất hiện — vì loader từ chối split rỗng;
còn tier `release` là manual evaluation, không phải tuning loop.

---

## 9. Phạm vi SourceQA — hẹp, và nói ra

Đây là **source identifier QA**: câu hỏi hỏi về một identifier có thật trong mã nguồn,
và một probe Rust chứng minh hành vi được claim là có thật.

**Không phải** (đừng suy ra): coding repair, real editor acceptance, coding parity,
hay chất lượng model. `runtime_profile` trong run identity là
`source-qa-read-only`; `provision()` ghi thêm `read_only = true` vào `tools.toml` và
thay `agents.toml` bằng instruction chỉ-đọc khi `WIND_BENCH_SOURCE_QA=1`.

Answer contract có version (`VERSION = "source-qa-v2"`, `source_qa.py:16`) và được
preflight kiểm khớp với manifest của subset (`run_p15_baseline.py:244-245`), nên đổi
contract mà không sinh lại subset sẽ bị chặn trước khi tiêu tiền.

---

## 10. Lệnh tái lập được

### Offline, không credential, không provider — chạy được ngay

```text
rtk proxy python evaluation/bench/run_bench.py --no-arm --out evidence/bench-coherence.json
rtk proxy python evaluation/bench/runner/check_split_contract.py
rtk proxy python evaluation/bench/runner/check_admission_contract.py --require-integrated
rtk proxy python evaluation/bench/runner/check_requirement_admission.py
rtk proxy python evaluation/bench/runner/check_agent_contract.py
rtk proxy python evaluation/bench/runner/check_harness_contract.py
rtk proxy python evaluation/bench/runner/check_manifest_contract.py
rtk proxy python evaluation/bench/runner/check_runtime_runner.py
rtk proxy python evaluation/bench/runner/check_p15_baseline.py
rtk proxy python evaluation/bench/runner/check_parallel_baseline.py
```

`check_runtime_runner.py` cần `target/debug/wind.exe` đã build; build trước:

```text
rtk proxy python scripts/cargo-lock.py cargo build -p wind-cli --locked
```

### Dry-run P1.5 — chạy mọi preflight, **không** gọi provider

```text
rtk proxy python scripts/run-p1-ling-baseline.py --dry-run --workers 1
```

`--dry-run` chạy cả oracle preflight lớp B (ra `cargo test`), ghi identity pin, rồi
dừng trước mọi provider call (`run_p15_baseline.py:690-693`).

### Giao thức live (OpenRouter)

Giao thức Ling hiện tại; dùng interpreter đã pin trong `.venv`, credentials chỉ
qua environment của process con và Cargo lock ngoài campaign:

```text
rtk proxy python scripts/run-p1-ling-baseline.py --workers 1
```

Lượt tám worker `20261006T103657888681Z` bị RATE_LIMIT, chỉ 7/31 verdict và
score null. Campaign một worker là điều kiện đo mới, không gộp hai campaign.
Trạng thái mới nhất tại `docs/roadmap/BASELINE.json.current_p1` và
`evidence/v2_execution/p1/progress.json`.

Điều kiện nghiệm thu:

- **Chưa có live baseline nào được nghiệm thu.** `X` vẫn UNKNOWN.
- Precondition hiện tại: endpoint OpenRouter trả **HTTP 200**. Đó là điều kiện cần,
  **không phải** bằng chứng. Số nghiệm thu chỉ xuất hiện khi `summarise()` ghi
  `meets_repeat_protocol = true`, `refused_runs = []` và `baseline_accepted = true`.
- Campaign directory là **append-only** (`mkdtemp` timestamp, `exist_ok=False`), nên
  một dry-run không bao giờ ghi đè pin của một run live.
- Credential chỉ được **đặt tên**, không đặt trong command, prompt hay log. Preflight
  chỉ kiểm *có set hay không*.
- `--provider-config` là một **đường dẫn**; profile chứa `credential_ref`, không chứa
  giá trị.
- Chạy 3 repeats theo tuần tự: mỗi repeat kiểm lại experiment identity trước khi bắt
  đầu, và repeat chồng lấn nhau sẽ khiến drift của một repeat mô tả cả campaign.

---

## 11. CI tiers — khai, không tuyên bố pass

`evaluation/bench/ci_tiers.py` **khai** ba tier và fail-closed khi cấu hình mâu thuẫn
với corpus:

| Tier | Trigger | Task | Chạy agent? | Credential |
|---|---|---|---|---|
| `smoke` | pull_request (offline) | 7 fixture tường minh (`SMOKE_TASKS`, `:228`), cả ba split | Không | Không |
| `nightly` | schedule (offline) | **mọi** VALID fixture, cửa sổ 30–100 | Không | Không |
| `release` | workflow_dispatch (manual) | VALID + HOLDOUT, `repeats = 3`, mode B | **Có** | `OPENROUTER_API_KEY` |

`.github/workflows/ci.yml` có job `ci-bench` (`:306`, `continue-on-error: true` ở
`:309`, gọi harness `--no-arm` ở `:325` — không truyền `--agent-cmd`, nên cột agent
không chạy, và đó là chủ ý vì CI không được có credential provider) cùng các guard
anti-fraud, trong đó có `check_split_contract.py` (`:362`). Job `ci-bench-smoke`
(`:453`) chạy `check_ci_tiers.py` và `check_parallel_baseline.py`.

> **Không có claim nào ở đây về hosted CI.** Người dùng đã **WAIVE** hosted CI; P0 đóng
> với `CLOSED_WITH_USER_CI_WAIVER`. CI offline chỉ chứng minh instrument còn chạy và
> corpus còn tự thống nhất — nó **không** đo chất lượng agent. Không đọc "CI xanh" là
> "baseline có số".

---

## 12. Muốn mở rộng thì sửa ở đâu

| Muốn làm | Sửa ở đâu |
|---|---|
| Thêm check coherence cho domain mới | `domain_cross_checks()` / `DOMAIN_REGISTRY` trong `run_bench.py` |
| Thêm probe Rust cho domain mới | `CASES` trong `source_qa.py`, rồi `build_task_subset.py` + contract guard |
| Khai thêm một exclusion | `INVALID` + `INVALID_TASK_PINS` trong `source_qa.py` — **trước** khi có số model nào |
| Đổi chính sách noise | `compare()` (`noise_floor`), tính theo đúng đơn vị của metric |
| Đổi số task tối thiểu để promote | `promote()` trong `run_p15_baseline.py` (`loaded < 30`) |
| Đổi phạm vi một tier CI | `TIERS` trong `ci_tiers.py`, rồi `check_ci_tiers.py` |
| Đổi số task của smoke tier | `SMOKE_TASKS` — liệt kê tường minh, không lấy "N cái đầu tiên" |

Chi tiết về runner, contract verdict và các phép thử chống gian lận nằm ở
[RUNNER.md](RUNNER.md).

---

## 13. Điều file này **không** nói

- Không có con số baseline agent. `X` là UNKNOWN.
- Không có claim hosted CI đã pass.
- Không có claim nào về coding repair hay coding parity.
- Corpus eligibility là 31/33; verdict coverage cần 31/31 VALID.
- Mọi số trong §4 là số **đọc từ artifact có commit/timestamp**, không phải số tôi
  vừa chạy ở lượt viết này.

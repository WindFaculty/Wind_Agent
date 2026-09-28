# Kế hoạch khắc phục — chạy lại Terminal-Bench 2.1 cho tới khi điểm số có nghĩa

- Ngày: 2026-09-27
- Bổ sung và đính chính cho [agent-optimization-plan.md](agent-optimization-plan.md) (v2, 2026-09-26)
- Phân tích nguồn: [../benchmark_runs/reports/PHASE_AC_LIVE_BENCH_20260926.md](../benchmark_runs/reports/PHASE_AC_LIVE_BENCH_20260926.md)
- Dữ liệu gốc: `model_requests` trong `agent/wind-state/wind.db` của 19 trial
  (`benchmark_runs/harness/harbor-jobs/{a-mimo-10,router-mimo-10}/`)
- Tái lập mọi con số: `benchmark_runs/harness/analyze_run.py` (đọc thẳng SQLite, không tin báo cáo nào)

> Quy ước của tài liệu này: mọi tuyên bố kèm `file:line` đã mở đọc thật, hoặc kèm lệnh
> `analyze_run.py` sinh ra con số đó. Báo cáo gốc sai ở bốn chỗ ảnh hưởng trực tiếp tới
> thứ tự ưu tiên — mục 1 nói rõ.

---

## 1. Bốn tuyên bố trong báo cáo gốc cần đính chính trước khi lên kế hoạch

Thứ tự ưu tiên của báo cáo là *"bound chi phí thất bại → nâng `--agent-timeout-multiplier`"*.
Bốn điểm dưới đây lật ngược thứ tự đó.

### 1.1 "82 % thời gian nằm trong request chết" — thực tế là 35 %

Báo cáo dòng 129–134:

```text
16 request thất bại × 362 s              = 5 792 s
tổng thời gian agent của 9 task          = 9 × 782 s = 7 038 s
→ 82 % thời gian nằm trong request chết thất bại
```

Đo lại từ `model_requests.requested_at → finished_at`:

| job | tổng thời gian turn | thời gian trong request chết | tỉ lệ |
|---|---:|---:|---:|
| `a-mimo-10` (in_process) | 6 989 s | **2 446 s** | **35,0 %** |
| `router-mimo-10` | 6 533 s | **1 672 s** | **25,6 %** |

Sai ở đâu: giả định mọi request thất bại đều chạy trọn 362 s. Chỉ **4/16** chạy tới
mốc 360 s; phần còn lại chết sớm vì ngân sách turn đã cạn. Histogram thất bại
(in_process): `{0s: 3, 30s: 1, 60s: 4, 100s: 2, 200s: 1, 320s: 1, 360s: 4}`;
median thất bại **78,9 s**, không phải 362 s.

Hệ quả: 35 % thời gian chết là một con số nghiêm trọng, nhưng **không phải con số
áp đảo**. Nó không giải thích vì sao phần lớn trial không đạt reward. Phần còn lại
phải tìm ở mục 1.2.

**Số liệu reward thật, đọc từ `verifier_result.rewards.reward` của từng trial:**

| job | reward > 0 | reward = 0 | trial errored |
|---|---:|---:|---:|
| `a-mimo-10` (in_process) | **2/10** (`feal`, `sqlite-db-truncate`) | 8/10 | 1/10 |
| `router-mimo-10` | **1/10** (`feal`) | 9/10 | **9/10** |

Không phải "9/10 không đạt reward" như báo cáo gốc nói: in_process thất bại 8/10.
Và điểm mấu chốt ở mục 3.6 — **verifier vẫn chạy và vẫn cho reward cho cả những
trial bị đánh dấu errored**, nên 9 lỗi của route router tốn *báo cáo và tín hiệu
canary*, không tốn điểm.

### 1.2 "Harbor giết agent phase ở 750 s" — chỉ đúng với một task

Báo cáo dòng 77–83 nói phần lớn task "không thể pass trong 750 s". Đọc
`config.json` của từng trial: `timeout_sec` **không đồng nhất** —
`overfull-hbox` = 750; `extract-elf` / `sqlite-db-truncate` / `query-optimize` /
`gcode-to-text` / `cancel-async-tasks` = 900; `dna-insert` / `dna-assembly` /
`feal` = 1800; `circuit-fibsqrt` = 3600.

Và 9/10 trial chạy trọn **783–784 s** rồi tự kết thúc, tức là `max_wall_ms = 780000`
(`wind_agent.py:456`) hết trước ngưỡng của harbor. Harbor chỉ thực sự giết
`overfull-hbox` — 1/10.

Hệ quả: nâng `--agent-timeout-multiplier` là cần thiết cho `overfull-hbox`, nhưng
**không** giải quyết 8 trial kia. Chúng tự dừng vì hết ngân sách turn của chính mình.

### 1.3 "Bound chi phí retry" — nhắm vào một đường đi không bao giờ chạy

Báo cáo dòng 211–213 và `agent-optimization-plan.md:66` đều dựa trên giả định
retry là con đường đang tiêu tốn thời gian. Đọc `wind-runtime-logs/*.jsonl` của
các request chết: sau mỗi lần thất bại, `provider.retry.scheduled` **có** bắn,
rồi ~2 giây sau `router.budget_exhausted: overall request deadline exceeded`
veto nó. `model_requests.attempt` luôn bằng **1** trên cả 130 + 140 request.

Không có request nào được thử lần thứ hai. Thứ cần bound không phải "số lần
retry" — mà là **một lần thất bại đơn lẻ đã ăn tới 35 % ngân sách turn**.

### 1.4 "Kết quả tốt bị ném đi" vì `verification_runs = 0` — reward không đến từ Wind

Báo cáo dòng 89: `feal-differential-cryptanalysis` được reward 1.0 "nhưng loop
không phát hiện được completion vì không có verification plan nào chạy".

Reward của harbor đến từ verifier chạy trên **workspace**, không đọc báo cáo của
Wind. `feal` (in_process) làm đúng việc, verifier pass, Wind vẫn báo
`wall-clock budget exhausted` — đó là hệ quả, không phải nguyên nhân.

Và `verification_runs = 0` không phải vì gate hỏng. `sqlite-db-truncate` có
`verification.state=PASSED`, criterion `targeted_0` chạy
`python -m py_compile pytest.py` và thoát 0. Gate chạy và đúng. Nó không chạy ở
9 trial còn lại vì kiểm tra ngân sách nằm **trên** đường gọi `try_complete`
(`execution_loop.rs:372` so với `:469` — xem mục G5).

**Kết luận đảo thứ tự:** 9/10 trial chết vì hết giờ *đang làm việc*. Một nhóm
trial bị phá bởi request chết, một nhóm khác bị cắt khi đang tiến triển — hai
nhóm **không chồng nhau**:

| nhóm | task | chẩn đoán | thuốc |
|---|---|---|---|
| A — 4 trial | `cancel-async-tasks` 31,2 % · `circuit-fibsqrt` 93,1 % · `dna-assembly` 71,6 % · `extract-elf` 40,3 % | request chết nuốt ngân sách | G1–G4 |
| B — 5 trial | `dna-insert` 50,7 % · `gcode-to-text` 12,5 % · `query-optimize` 12,6 % · `feal` 0,5 % · `sqlite-db-truncate` 0,0 % | bị cắt khi còn đang làm việc | G6 |

(`analyze_run.py a-mimo-10`; `dna-insert` nằm giữa hai nhóm.)

Nên **G6 (nâng ngân sách thời gian) phải đứng trước G3**, trái với thứ tự trong
báo cáo gốc. Nâng ngân sách mà chưa bound request chết sẽ tạo ra nhiều request
360 s hơn — nhưng chỉ trên 4/9 trial, và 5/9 trial kia sẽ hết bị cắt.

> **Cảnh báo, thêm sau khi kiểm chứng G3 (2026-09-27).** Lập luận trên giả định
> G3 đang chạy. Nó **không chạy** — xem mục "G3 viết xong nhưng chưa có tác dụng
> gì" ở phần G1+G3. Nên khoảng cách giữa G6 và G3 **rộng hơn** so với bản thảo:
> nâng ngân sách bây giờ sẽ chữa 5/9 trial nhóm B, nhưng trên 4/9 trial nhóm A
> thì mọi request chết vẫn ăn trọn 360 s **không có bound nào**, vì cái bound
> (`BudgetLedger`) chưa được nối vào loop. Thứ tự an toàn là: **nối G3 → rồi mới
> G6**. Nếu buộc phải G6 trước, phải chấp nhận 4/9 trial đó tệ hơn.

---

## 2. Những gì báo cáo gốc nói đúng, đã kiểm chứng

| tuyên bố | bằng chứng |
|---|---|
| `mark_streaming` không có caller nào | `grep -rn mark_streaming --include=*.rs` chỉ ra `:186` (định nghĩa); `first_token_at` NULL trên 0/130 và 0/140 request |
| Không có event `provider.request.completed` | chỉ có `provider.request.failed` |
| TTFT chỉ là bộ đếm trong RAM | `wind-model/src/application/metrics.rs:68-73` |
| `PROVIDER_INTERNAL` 12 lần là deadline bị bọc lại | xác nhận cơ chế ở mục 3.1 |
| `saw_activity()` tính reasoning là hoạt động | `assembler.rs:237`; nhánh first-token `attempt.rs:173` yêu cầu `!saw_activity()` |
| Tỉ lệ thất bại 12 % → 7 %, p50 9,9 → 12,4 s giữa hai route | `analyze_run.py a-mimo-10 router-mimo-10` |

---

## 3. Nguyên nhân gốc mới, không có trong báo cáo

### 3.1 `dispatch.rs` làm mất lỗi gốc khi retry, rồi bịa một lỗi khác

`error_kind` thực tế của 12 lỗi kia là `SERVICE_UNAVAILABLE` (báo cáo gọi nhầm
`PROVIDER_INTERNAL` — đó là cột `error_code`). Chuỗi nhân quả, từng bước:

1. `attempt.rs:116-119` — deadline 360 s hết → `timeout_hit` → `ProviderErrorKind::Timeout` (`attempt.rs:234-238`).
2. `dispatch.rs:403` — `Timeout` là retryable (`domain/error.rs:107`), còn ngân sách lần thử → `continue` để thử lại. **`last_error` không được gán** ở nhánh này (chỉ gán ở `:69`, `:139`, `:405`).
3. Vòng lặp quay lại → `ledger.authorize` → `budget.rs:114-115` `now >= self.deadline` → `Err(DeadlineExceeded)` → `budget_rejection` set → `break`.
4. `dispatch.rs:422-430` — `last_error` vẫn `None` nên `unwrap_or_else` dựng lỗi mới:
   `ServiceUnavailable("provider routes exhausted: overall request deadline exceeded")` (chuỗi ở `budget.rs:68`).
5. `domain/error.rs:138-140` — `ServiceUnavailable` → `ErrorCode::ProviderInternal`.
6. `failure_commit.rs:59` — ghi `error_code` đó vào DB.

Một hết deadline bị báo thành "provider không khả dụng". Đây là lỗi phân loại
thật, một chỗ sửa, và nó là lý do `error_kind` trong DB không dùng được để chẩn
đoán bất cứ thứ gì.

### 3.2 Cấu hình timeout của harness không bao giờ tới được request

`runtime/wind-runtime/src/composition/providers.rs:484`:

```rust
let agent_config = AgentConfig {
    model_id,
    strategy: wind_agent::AgentStrategy::Direct,
    ...
    timeouts: RequestTimeouts::default(),   // <-- :484
};
```

`providers.toml` của harness đặt `first_token_timeout_ms = 300000`,
`idle_timeout_ms = 180000`, `overall_timeout_ms = 300000`
(`wind_agent.py:139-141`).

> ⚠️ **Đính chính 2026-09-27 — cơ chế bản thảo nói sai, và nó đổi cả đánh giá rủi ro
> merge.** Bản thảo viết rằng cả ba giá trị đều không tới được request và thứ chạy
> là fallback 30 s/60 s ở `attempt.rs`. **Sai.** `routing/timeouts.rs:9-31`
> `effective_timeouts` làm `request.timeouts.X.or(instance.timeouts.X)` cho cả bốn
> trường, và được gọi tại `dispatch.rs:149`, truyền vào `run_attempt` ở `:258`. Với
> `AgentConfig::timeouts` toàn `None`, `.or()` rơi xuống **giá trị của instance** —
> vốn đã được dựng đúng ở `providers.rs:277,367` (15 s / **300 s** / **180 s** /
> 300 s, xem `providers.rs:854-859`).
>
> ⇒ **first-token 300 s và idle 180 s đã có hiệu lực từ trước.** `unwrap_or(30_000)` /
> `unwrap_or(60_000)` ở `attempt.rs:146-147` chỉ là fallback cuối, chỉ chạy khi cả
> request lẫn instance đều `None` — không xảy ra trên cấu hình này.
>
> **Giá trị thật sự bị mất chỉ là `overall_timeout_ms`.** `gateway.rs:292-295` đọc
> thẳng `request.timeouts.overall_timeout_ms`, **không** đi qua `effective_timeouts`,
> nên rơi về `self.limits.max_request_duration_ms` = **360 s** thay vì 300 s đã cấu
> hình.
>
> **Hệ quả cho thứ tự merge.** G1.1 **không** kích hoạt mới một first-token 300 s —
> nó đã bật. G1.1 làm (a) `overall_timeout_ms` mang đúng 300 s đã cấu hình, và (b)
> cấu hình agent trở thành nguồn chuẩn thay vì trông dựa vào phép gộp phía gateway.
> Rủi ro vẫn có thật, nhưng đến từ **G2** — `saw_visible_output` là thứ làm nhánh
> first-token thực sự **bắn**, và nó sẽ bắn ở 300 s. **G1.1 và G2 vẫn phải merge
> cùng nhau.**

`wind doctor` vẫn in `[PASS] provider_timeouts` trên cấu hình chết này.

**Cảnh báo quan trọng — hai lỗi này triệt tiêu lẫn nhau.** Nhánh first-token
(`attempt.rs:213-240`) đòi hỏi `!saw_visible_output()`, mà reasoning làm
`saw_activity` thành true ngay — nên nhánh đó **chưa bao giờ bắn**. Nếu G2 làm nó
bắn mà G1.1 chưa sửa xong, first-token sẽ bắn ở **300 s**. Hai việc phải xuất hiện
**cùng một lần merge**.

### 3.3 Không tồn tại cờ nào tách reasoning khỏi "first token"

`saw_activity` được set ở 6 nhánh của `assembler.observe()`
(`assembler.rs:221, 237, 248, 271, 290, 300`) và không có đường nào tắt đi.
`wind-router` có `is_meaningful_event()` (`timeout.rs:175-184`) — cùng ngữ nghĩa
với reasoning, nhưng **lệch ở `UsageUpdate`** (in_process coi là hoạt động,
router thì không) và `ToolCallCompleted` (ngược lại).

Hai bản invariant đều đang **ghim** "reasoning là progress" bằng test:
`wind-model/tests/stream_invariants.rs:237-264` và `wind-router/src/timeout.rs:546-584`.
Đổi hành vi này là một thay đổi, hai nơi, không có cờ cấu hình.

⇒ Hệ quả vận hành: **cách duy nhất để bound một model chỉ-reasoning hiện nay là
hạ `overall_timeout_ms` — tức giết mọi request, kể cả cái đang stream tốt.**

### 3.4 HTTP 504 ở đúng 60,1 s — chế độ hỏng thứ hai, không retry

4 request của `cancel-async-tasks` (cả hai route) chết với
`kind=TIMEOUT, code=PROVIDER_TIMEOUT`, message `"provider returned HTTP 504"`,
`phase=request_sent`, thời lượng **60,1 s**. Chúng đi thẳng tới
`router.routes_exhausted` — **không có retry nào được lên lịch**. Đây không phải
bản sao của lỗi deadline: nó là giới hạn phía provider, cần hạ tầng xử lý riêng.

### 3.5 Mỗi request chết đều không để lại dấu vết

Đọc trực tiếp 16 request thất bại của `a-mimo-10`: `committed = 0`,
`committed_at = NULL`, `response_json` rỗng, và **không có dòng `model_usage`
nào** cho chúng. 362 s công việc provider bị vứt, đồng thời chi phí token của nó
vô hình với bộ kế toán. Không sửa cái này thì mọi cổng chặn ở G3 đều đo trên số
không đầy đủ.

### 3.6 Request cuối của 8/9 trial chết với ngân sách turn gần như cạn

Đối chiếu `requested_at` của request cuối với `started_at` của turn: phần lớn
trong 9 trial (cả hai route) chết ở request **thứ N với ~0 s còn lại** — tức agent
đang tiến triển và bị cắt, không phải đang kẹt. Ví dụ `feal` (router): 20 request,
294 s đã dùng, **486 s chưa dùng** — nhưng vẫn kết thúc bằng
`NonZeroAgentExitCodeError` (exit 70, "wall-clock budget exhausted").

**Sửa lại nguyên nhân (bản thảo trước gán cho adapter — sai).** Nguyên nhân thật
là **lỗi parse JSON**, không phải nhánh phân loại exit code của adapter. Kiểm lại
bằng chứng thật trên `router-mimo-10/feal-differential-cryptanalysis__BjRCtNR`:

| bằng chứng | kết quả |
|---|---|
| `exception.txt` | `NonZeroAgentExitCodeError: wind run exited 70 without a CodingReport` |
| `agent/wind-result.json` | **không tồn tại** |
| `agent/wind-stdout.txt` + parser hiện tại | **ra report đúng**: `turn_id = trn_001a0df2c6d76000058000007`, `outcome = {"Failed": {"reason": "wall-clock budget exhausted"}}` |
| `agent/wind-stdout.txt` + parser cũ (`text[first { .. last }]`) | `JSONDecodeError: Extra data: line 7 column 1` |

Parser cũ quét từ `{` đầu tiên tới `}` cuối cùng. Route `router` ghi xen giữa
các object `{"event": "progress", ...}` của `RouterProgressSink`, nên mảng text đó
không còn là JSON đơn — parser trả `None`, adapter ném `NonZeroAgentExitCodeError`,
`wind-result.json` không bao giờ được ghi. Route `in_process` không có progress
tick nên không dính. Khớp chính xác **8/10 trial router** với **1/10 trial
in_process**.

⇒ `_parse_payload` hiện tại (`wind_agent.py:852-887`, quét từ cuối và lấy object
có `turn_id`) đã sửa đúng, nhưng nó **không phải thay đổi của G5.3** — nó đã
được sửa bởi phiên khác, sau khi job chạy. G5.3 làm phần còn lại: biến việc giữ
report thành **quy tắc** thay vì **may rủi** (xem bảng G5).

**Và nó không tốn điểm.** `feal` vừa `NonZeroAgentExitCodeError` vừa
`reward = 1.0` — verifier chạy trên workspace và quyết định thành công, không
phụ thuộc report của agent. Cái mất là `n_errors`, canary, và khả năng audit.

### 3.7 Latency bị điều khiển bởi độ dài câu trả lời, không phải độ dài context

`context_tokens` trong báo cáo là **tích luỹ** cả turn, không phải per-request.
Đo phân bố input token theo từng request: p50 ≈ 8,9 k · p90 ≈ 31 k · max ≈ 57 k.
Không request nào chạm ngưỡng context. ⇒ **Phase D (context economics) không phải
nút thắt cho 10 task này**; kéo dài nó lên đầu bảng ưu tiên là sai.

### 3.8 Canary không bắt được trial chết — **đã sửa, đây là mô tả lỗi quá khứ**

Bản lỗi (đã rút lại, giữ lại để người đọc thấy nó từng tồn tại):

```python
# Harbor counts errored trials inside `n_completed_trials`; the two are not
# disjoint. `finished` is therefore the completed count itself.
completed = int(stats.get("n_completed_trials", 0))
finished = completed
```

Một trial chết vì `AgentTimeoutError` vẫn được tính là "finished", nên cổng canary
xanh cho một job mà `overfull-hbox` chết trước khi Wind kịp báo cáo.

**Sai vì lập luận đảo ngược.** Đúng là hai số *không rời nhau* — nhưng điều đó kéo
theo `finished = completed − errored`, **không phải** `finished = completed`. Trong
10 job đã lưu, **10 job trước khi sửa báo xanh sai**; nặng nhất là
`router-mimo-10` có `completed=10` nhưng `errored=9` — tức chỉ **1/10** trial thật
sự xong mà canary vẫn xanh. Bản sửa ở `verify_canary.py:90-91`; xem G7.

### 3.9 Router tốn ~2,5 s/request — **đã đo, và con số đó không đo được cái nó tưởng**

Báo cáo gốc dòng 315–317 nói thẳng là chưa tách được. Sau G8 thì đã tách được, và
kết quả là **con số 2,5 s không có nghĩa như báo cáo gốc nghĩa**.

**Nguồn của 2,5 s là gì.** `benchmark_runs/reports/PHASE_AC_LIVE_BENCH_20260926.md:284-296`.
Con số là `12,4 − 9,9`, tức **hiệu của hai trung vị** của `finished_at − requested_at`
(`analyze_run.py:70-74` — đã mở đọc), lấy từ **hai job 10 task không ghép cặp**. Mà
`requested_at` đóng dấu lúc *tạo* request, trước mọi lời gọi mạng
(`model_step.rs:146`), nên khoảng đó chứa **toàn bộ thời gian provider ở upstream**.

Bằng chứng phản bác trong chính bảng đó: p50 chậm hơn 2,5 s, nhưng **p90 nhanh hơn
42,7 s** (151,1 → 108,4). Một chi phí cộng thẳng hằng không tạo ra p90 nhanh hơn 43 s.

⇒ Hai mục dưới đây từng là **giả định về một thứ chưa được đo**, nay đã thay bằng
số. Ghi lại ở đây để người đọc không dùng chúng làm tiền đề.

**(a) ~~`wind-router` không in log nào cả~~ — đã sửa ở G8.0.** Trước đây đúng:
`Cargo.toml` không khai `tracing-subscriber`, `main.rs` không đọc `RUST_LOG`. Nay
`main.rs:48` gọi `init_tracing()`, chỉ bật khi `RUST_LOG` có mặt (mặc định im lặng),
dùng `EnvFilter::try_new` và `try_init` để filter sai không bị nuốt im lặng.

**(b) ~~Toàn bộ +2,5 s là chi phí của tầng vận chuyển + tầng bền vững~~ — SAI, đã
rút lại.** `wind-model/Cargo.toml` đúng 5 dependency là thật (không `rusqlite`,
không `axum`, không `reqwest`, không `tokio`), nhưng từ đó **không** suy ra
"2,5 s là chi phí router": phép trừ đó vốn đã lẫn thời gian provider.

**Vì sao không tách được hop HTTP của router.** Cửa sổ cần đo nằm giữa
`dispatched_at` và `first_token_at`, mà `first_token_at` **NULL trên 0/2595
request** trong 204 file `wind.db` đã lưu (đo lại 2026-09-27). Cột đó là sản phẩm
của G0 mà chưa run nào chạy qua ⇒ **G0 là tiền đề của G8**, không phải ngược lại.

Ba cấu trúc nghi vấn từng liệt kê ở đây. **Cả ba đều đo rồi, và cả ba đều không
giải thích 2,5 s:**

| cấu trúc | file:line | nghi gì | **kết quả đo** |
|---|---|---|---|
| `RequestStore` = **một** `Mutex<Connection>` | `persistence.rs:48-53` | mọi request serialize qua một khóa | `count_non_terminal` 4.130 µp ở 50 000 dòng, nhưng chạy **trong `BEGIN IMMEDIATE`** — nút thắt thật là **ghi tranh chấp**, không phải đọc |
| **Một transaction riêng cho MỖI event stream** | `persistence.rs:329-377` | vài nghìn event = vài nghìn transaction | 6,7 µp/event p50 trên NTFS, 5,4 µp trong RAM — **delta +1,3 µp** |
| Client poll status **mỗi 100 ms** | `client.rs:39`, `state.rs:736-759` | 40 truy vấn/giây/request | một poll = 242 µp × 10/giây = **0,24% một core**. Tự nó tốn 2,5 s thì một request phải stream ~17 phút |

**Phép tương phản đĩa (G8.2) không làm được đúng như plan yêu cầu, và sự thật là
không cần làm.** Máy này không có volume RAM (`Get-Volume`: mọi ổ đều
`DriveType = Fixed`) và không có quyền admin. `:memory:` ở mức router cũng
thất bại: `RouterService::open` (`router.rs:186`) gọi `writer_lock::acquire`,
`writer_lock.rs:8-10` nối `.writer.lock` vào path ⇒ `:memory:.writer.lock`, mà
Win32 từ chối `:` trong tên file.

Lý do phép tương phản plan định nghĩa **sẽ cho kết quả bằng cấu trúc**: `.wind/router.db`
của repo là **4 KB — một page SQLite**, tức toàn bộ file đã nằm trong page cache sau
lần chạm đầu tiên. Một tmpfs sẽ không đổi được gì, nên "delta ≈ 0" sẽ chứng minh
**không** cái gì. Thay bằng phép tương phản SQLite thuần (cùng SQL, cùng dữ liệu,
đúng `PRAGMA journal_mode = WAL` + `synchronous = NORMAL` như `persistence.rs:94-95`):

| 50 000 dòng | file (NTFS, WAL) | `:memory:` | delta |
|---|---|---|---|
| 4 truy vấn p50 | 24,7 µp | 18,1 µp | +6,6 µp |
| `COUNT` p50 | 4.094,3 µp | 4.097,3 µp | **−3,0 µp = 0,07%** |

⇒ **Đĩa không phải thủ phạm.** 6,3 ms mà `/health/ready` mất ở trần retention là
**CPU quét index**, không phải I/O.

**Hai kết quả ngược với plan, đáng ghi lại:**

1. Endpoint **4 truy vấn rẻ hơn endpoint 1 truy vấn** — `/v1/model-requests/{id}`
   238 µp so với `/health/ready` 260 µp. "Số truy vấn" là tiêu chí **sai** để đo
   tài nguyên. *Tôi tự chạy lại, cả hai số tái lập trong nhiễu.*
2. `/health/ready` **tăng tuyến tính theo số dòng**: 130 µp (0 dòng) → 278 µp
   (1 000) → 1.429 µp (10 000) → **6.293 µp** (50 000 = trần retention mặc định,
   `retention.rs:33`), và 6,3 ms đó nó **giữ `RequestStore::lock()`**.

**Suy luận "delta ≈ 0 ⇒ tranh chấp mutex" trong plan là sai.** Delta ≈ 0 loại được
đĩa, nhưng cũng nhất quang với "không có nút thắt ở đường đọc" — và đúng là vậy.
Cộng **có chủ ý vượt mức** mọi thành phần vào một request, trường hợp xấu nhất
đo được là 44,2 ms — thấp hơn 2,5 s **56 lần**.

Chi tiết đầy đủ, kèm mọi lệnh và số mẫu: `benchmark_runs/harness/g8-router-cost-report.md`.

Điểm còn đúng trong những ghi chú cũ ở đây, giữ lại vì nó giải thích vì sao con
đường đo bị chặn: `spawn_progress_watcher` trả `None` sớm nếu không có progress
sink (`client.rs:740`), nhưng harness **có** gắn sink — và điều đó *giữ* watcher
sống chính là thứ làm một poll chạy mỗi 100 ms. Trích dẫn cũ ghi
`wind_agent.py:817-819`; đường dẫn đúng là
`benchmark_runs/harness/wind_harbor/wind_agent.py:860-863` (`RouterProgressSink`
ghi vào cùng một stream).

`PRAGMA synchronous = NORMAL` + `journal_mode = WAL` (`persistence.rs:94-95`) nghĩa
là commit **không** fsync — giả thuyết ban đầu "tranh chấp mutex chứ không phải
I/O đĩa" đã được đo và **giữ lại**: xem bảng phép tương phản ở trên.

### 3.10 Agent không ghi được byte nào vì path tuyệt đối bị chặn — **đã sửa, có bằng chứng**

Model trả lời `write_file(path="/app/regex.txt")`. Resolver của workspace **chỉ nhận
đường dẫn tương đối**, nên path đó không resolve được; `paths_in_scope` coi path không
resolve là ngoài scope, và `hard.deny.outside_workspace` chặn. Lỗi trả về **giống hệt**
một hành vi trốn ra workspace, nên model thử lại y nguyên spelling đó mãi.

Run `p42`, cùng task `regex-log` cùng model `north-mini-code:free`:
**70 lần `write_file` bị DENY**, 3 lần `read_file` bị DENY, **0 byte nào được ghi**,
kết thúc bằng `no verification plan was provided`. Các tool không nhận path thì chạy
bình thường (11 `repository_tree`, 3 `grep_text`, 1 `search_files` SUCCEEDED) — đúng
mẫu "đọc được, không viết được".

Cách sửa: chuẩn hóa **trong pipeline, trước khi dựng `ToolOperation`**
(`tools/pipeline/mod.rs:228`), để `arguments`, `arguments_hash`, resource paths của
policy và `execute_authorized` (`:352`) đều đọc **cùng một giá trị**. Chỉ chuẩn hóa ở
đầu vào policy thì policy sẽ ALLOW rồi executor nổ trên đúng path vừa được duyệt.
Cộng thêm `description` nói rõ tham số là tương đối với workspace root. Chi tiết cơ
chế ở `wind-adapters/ARCHITECTURE.md` invariant 7.

**Bằng chứng sau khi sửa** (run `p43`, cùng task, cùng model; đọc `tool_operations`
trong container lúc phút 11):

| `tool_id` | ALLOW | DENY | Ghi/đọc thành công |
|---|---|---|---|
| `write_file` | 24 | **1** | 2 `SUCCEEDED`, 22 `FAILED` |
| `edit_file` | 5 | 0 | 2 `SUCCEEDED` |
| `read_file` | 10 | **0** | 10 `SUCCEEDED` |

Trong container có thật `/app/regex.txt` (246 byte) và `/app/test_log.txt`; trước đó
không có file nào. `arguments_json` của các lần ghi thành công chứa đường dẫn **tương
đối** (`"path":"regex.txt"`).

Hai loại thất bại còn lại **không phải hồi quy của lỗi này**:

- `DENY` duy nhất là `path="."` — ghi vào chính thư mục gốc. Từ chối là **đúng**.
- `FAILED` đều là `PRECONDITION_MISMATCH`, thông điệp
  `regex.txt already exists; expected_hash is required to replace it`. Đây là hành vi
  đúng của guard ghi đè (xem 3.11).

⇒ **Lỗi path tuyệt đối đã hết.** Trial này vẫn **đỏ (reward 0,0)**, nhưng vì lý do khác
(3.11). Verifier đọc `/app/regex.txt` (`test-stdout.txt:165`) và
`re.findall(...)` ra **`[]`**, trong khi bộ kiểm chứng cần đúng 9 ngày
(`test-stdout.txt:90`).

Mạch nhân quả đã đo được: file được ghi **đúng một lần** lúc 19:48 (246 byte) và
**không bao giờ được thay** — cả 22 lần tinh chỉnh sau đó đều chết ở
`PRECONDITION_MISMATCH`. Nội dung cuối cùng là **bản nháp đầu tiên**, không phải bản
model muốn. Regex đó `re.compile` được nhưng không khớp gì với log mẫu của test.

### 3.11 Tham số `create` được khai trong schema nhưng không hàm nào đọc — **mới, chưa sửa**

Trong run `p43`, model lặp lại `write_file` lên `regex.txt` **22 lần**, mỗi lần một
nội dung regex khác nhau, mỗi lần đều ăn `PRECONDITION_MISMATCH`. Nó không hề thử
truyền `expected_hash`, dù `read_file` trả về `content_hash` và nó **đã** làm đúng
việc đó một lần qua `edit_file`.

Nguyên nhân có một phần nằm ở hợp đồng tool: schema khai một lối thoát mà code
không hiểu.

| Nơi | Khai gì | Thực tế |
|---|---|---|
| `mutate.rs:61` (`write_file`) | `"create": {"type": "boolean"}` | Không đọc |
| `mutate.rs:262` (`apply_patch`) | `"create": {"type": "boolean"}` | Không đọc |
| `mutate.rs:451` (`preview_patch`) | `"create": {"type": "boolean"}` | Không đọc |

`grep -rn 'create' --include=*.rs infrastructure/adapters/wind-adapters/src/tools/`
→ **4 hit**: ba dòng schema trên, cộng `pipeline/mod.rs:306`
(`approval.create_request`, không liên quan). **Không `execute` nào đọc `create`.**

Thân `WriteFile::execute` (`mutate.rs:94-113`) chỉ có hai nhánh: file tồn tại thì bắt
buộc `expected_hash` khớp, không có thì trả `PRECONDITION_MISMATCH`. Nhánh `(Some(_), None)`
tại `:102-106` **không hề nhắc `create`** trong thông điệp lỗi, nên model không có cách
nào suy ra từ lỗi rằng lối thoát mà schema hứa cho nó đã bị bỏ qua.

**Hậu quả đo được, không phải suy đoán.** `regex.txt` chỉ được ghi **đúng một lần** và
giữ nguyên như vậy tới lúc verifier chạy. 22 lần tinh chỉnh sau đó đều thất bại, nên
file mà test đọc là **bản nháp đầu tiên** — dẫn tới reward 0,0. Đây là lý do trực tiếp
khiến trial đỏ, không phải hệ quả của 3.10.

**Vì sao chưa sửa ngay.** `create: true` mà ghi đè được thì **làm nghỏng** chốt
chặn ghi đè theo hash, mà chốt đó bảo vệ khỏi việc model đè lên thay đổi của người
khác. Đây là quyết định thiết kế về mức fail-closed, không phải sửa lỗi kỹ thuật thuần
— nên để quyết định. Ba hướng, theo thứ tự ít phá vỡ nhất:

1. **Bỏ `create` khỏi cả ba schema** và sửa thông điệp lỗi ở `mutate.rs:104` thành
   `...; pass expected_hash to replace, or use edit_file`. Đây là cách **trung thực
   với code hiện tại** và đáng làm trước cả khi chưa quyết định (2).
2. **Nối `create` vào hành vi** nhưng giới hạn: chỉ cho ghi đè khi file **chưa từng** được
   đọc trong turn, và ghi kèm cảnh báo. Vẫn giữ được chốt chặn với người khác.
3. **Không làm gì với `create`**; thay vào đó dạy model đi qua `edit_file` bằng cách đưa
   `expected_hash` vào mô tả tool. Rẻ nhất, nhưng run `p43` cho thấy model không tự
   suy ra được.

Còn một điểm cần đo riêng trước khi kết luận model "vô dụng": trong 22 lần lặp, nội dung
regex **mỗi lần một khác**, tức nó đang **tinh chỉnh** chứ không phải lặp vô thức. Cần
đếm thêm ở một task không cần ghi đè để biết đây là vòng lặp do hợp đồng tool hay do
năng lực model.

---

## 4. Kế hoạch thực thi

Mỗi giai đoạn có một cổng nghiệm thu **đo được**, không phải "test xanh". Thứ tự
dưới đây là thứ tự phụ thuộc, không phải thứ tự ưu tiên.

```text
G0 (đo lường)  ──┬──► G1 + G3 + G5 (một đợt, phải cùng merge về mặt luật)
   │             │        │
   │             │        └──► G2 (đặt tham số từ phân bố đo được)
   │             │                    │
   │             └──► G4 (phân loại, độc lập với G2)     │
   │                                                          │
   └──► G8 (đo router, song song, không sửa gì)             │
                                                              ▼
                                          G6 (nâng ngân sách) ──► G7 (canary)
```

**Trạng thái, 2026-09-27 — đọc trước khi đọc phần còn lại:**

| giai đoạn | code | cổng nghiệm thu | ghi chú |
|---|---|---|---|
| G0 đo lường | xong | **chưa chạy** | cơ chế đã được test ở tầng lưu trữ (2/2, mutation-verified); cần 1 trial live để đo |
| G1 sửa đường thất bại | xong | **chưa chạy** | |
| G2 tách `saw_activity` | xong cả hai route | **chưa chạy** | con số 45 s **chưa ai chọn** — xem ⚠️. Cả hai route (`wind-model`, `wind-router`) đã **mutation-verified** |
| G3 ngân sách dead-time | xong, mutation-verified | **chưa chạy** | cổng `waste% ≤ 30 %` cần run thật |
| G4 phân loại lỗi | xong, mutation-verified | **chưa chạy** | 60/60 hàng đã kiểm chứng lại |
| G5 đường hoàn tất | G5.1–G5.3 xong về code | chưa chạy | +18 test, 2 mutation tôi tự chạy lại đều khớp; con số 90 s là **suy luận**, chưa đo |
| G6 ngân sách thời gian | **đã có sẵn từ trước** | chưa chạy | bảng cũ ghi "chưa làm" — sai, đã sửa |
| G7 canary | **đã có sẵn từ trước** | **đạt** | tôi tự chạy: `a-mimo-10` ĐỎ exit 1, `a-liveness-1b` XANH exit 0 |
| G8 đo chi phí router | G8.0–G8.2 + G8.3-a xong | **không đạt** | 2,5 s không phải phép đo router — xem 3.9; G8.3-a kết luận **không** sửa `persistence.rs` |

Không giai đoạn nào có cổng nghiệm thu đã chạy **trên dữ liệu benchmark thật** —
trừ G7, vốn chạy được vì đọc lại job đã lưu. Toàn bộ phần còn lại của kế hoạch là
**giả định về hành vi thật**, chưa phải kết quả đo. Số kiểm thử xanh ở mục 7.1 chỉ
chứng minh code *đúng với spec*, không chứng minh spec đúng với benchmark.

Một số liệu nền đáng ghi lại: **`first_token_at` khác NULL trên 0/2595 request** trong
204 file `wind.db` đã lưu (đo 2026-09-27). Điều đó **không phải hỏng** — cột mới,
chưa run nào chạy qua code G0 — nhưng nó có hai hệ quả: cổng G0 chưa thể đạt được
bằng dữ liệu cũ, và **G8 không thể tách hop HTTP của router** cho tới khi có một
run thật (mục 3.9).

### G0 — Sửa đo lường (tiên quyết, không có nó thì G1–G3 là phỏng đoán)

| # | việc | file:line | trạng thái |
|---|---|---|---|
| G0.1 | Đóng dấu thời điểm token đầu tiên. `mark_streaming` **bỏ** (xem bên dưới) | `model_step.rs:223-310` | xong |
| G0.2 | Thêm `elapsed_ms` + `ttft_ms` vào `model.response.completed` | `response_commit.rs:102-107` | xong |
| G0.3 | Ghi usage một phần cho request thất bại, để chi phí token không biến mất | `failure_commit.rs:113-117, 149-179` | xong |
| G0.4 | **Sửa mục tiêu** — xem mục "G0.4 đã đổi" bên dưới | `response_commit.rs:108-127` | xong (khác kế hoạch) |
| G0.5 | Đưa `first_token_at`/TTFT vào `analyze_run.py` | `benchmark_runs/harness/analyze_run.py:109-171` | xong |

**G0.1 — vì sao bỏ `mark_streaming` thay vì gọi nó.** Hàm cũ nhận `&WriteTx`, mà
G03 §49 cấm mở transaction quanh lời gọi mạng — nên agent *không thể* gọi nó
giữa lúc stream đang mở. Nó cũng chưa có caller nào. Cách làm thay thế: `RunConsumer`
đóng dấu thời điểm trong bộ nhớ, transaction commit ghi xuống qua
`record_first_token` (`persistence/model/request.rs:200-212`). Cột
`first_token_at` đã có sẵn từ `migrations/sqlite/0003_model_gateway.sql:23` nên
không cần migration. Cả hai route đều phủ vì `select_model_port` trả về đúng
một `Arc<dyn ModelPort>` (`composition/providers.rs:186-212`) đổ vào
`facade.rs:31`, và `stream_model_step` bọc nó bằng `RunConsumer`
(`model_step.rs:223,231`).

"Visible" = text + tool, **không** tính reasoning — xem lý do ở G2.

**G0.4 đã đổi — cột `attempt` không phải lỗi.** Kế hoạch cũ bảo ghi đúng giá
trị `attempt`. Điều tra thì ra ngược lại: `attempt` ghim cứng 1 ở
`agent/repository.rs:222` là **đúng về cấu trúc** — coding loop mở
`request_id` mới cho mỗi model step, nên một dòng = một lần gọi ở tầng đó. Lỗi
thật là retry của gateway **vô hình** trong DB của agent: một run retry bốn lần
và một run không retry cho ra cùng một bản ghi. Sửa đúng chỗ là đưa
`AttemptSummary` ra event (`attempts`, `attempt_details` trong
`model.response.completed`; `attempts`, `attempts_total_ms`, `had_first_token`
trong `model.request.failed`). **Không sửa cột.**

**Cổng (chưa đạt):** chạy lại 1 trial với build có G0. `first_token_at` khác
NULL trên **>95 %** request thành công; **100 %** request có `elapsed_ms`; mọi
request thất bại có dòng `model_usage`. Dữ liệu cũ không dùng để kiểm cổng này
được — `analyze_run.py` in `ftok% = 0` và "TTFT: khong co mau" trên toàn bộ job
cũ, vì các trial đó chạy trước khi có bản ghi.

### G1 + G3 — Sửa đường thất bại (một đợt, không tách)

G1 nối cấu hình timeout thật, G3 bound chi phí theo **thời gian** thay vì theo
số lần. Hai cái này phải cùng merge với G2 vì lý do ở mục 3.2.

| # | việc | file:line | trạng thái |
|---|---|---|---|
| G1.1 | `AgentConfig::timeouts` lấy từ instance thay vì `default()` | `providers.rs:577` (sau khi sửa) | xong |
| G1.2 | `wind doctor` phải phát hiện cấu hình không tới được request — hiện in `[PASS]` trên cấu hình chết | `doctor_gates.rs:149-243` | xong |
| G3.1 | `derived_request_timeouts_after_failure` nhận `last_failure_elapsed_ms`; deadline của lần sau **suy giảm** thay vì lặp lại 360 s | `request_recovery.rs:136-183` | xong, **đã nối** |
| G3.2 | `request_failure_with_cost` mang tín hiệu thời gian, không chỉ đếm `streak` | `request_recovery.rs:400-450` | xong, **đã nối** |
| G3.3 | Sổ chi phí chết theo turn, chặn tổng thời gian request vô ích trong một turn | `ledger.rs:98-104, 524-534` | xong, **đã nối**, mutation-verified |

**G3.3 đã viết xong — mô tả cũ trong bản thảo đã lỗi thời.** Bản thảo ghi
`BudgetLedger` *"hiện chỉ có `limit/settled/reserved/usage_unknown`, chưa có trục
thời gian"*. Sai: trục thời gian **đã có** — `DeadTime { allowance_ms, burned_ms }`
(`ledger.rs:98-104`), `charge_dead_time` (`:524-534`), `DeadTime::verdict` trả
`DeadTimeVerdict::Vetoed` khi cháy hết hạn mức (`:146-155`), `DeadTimeVerdict`
(`:179-182`). Trục này mới là thứ chặn: một turn đã cháy hết allowance thì không
được phép bắn thêm một request nào nữa.

#### ⚠️ G3 đã viết xong nhưng **chưa có tác dụng gì** ở production — và đã được nối lại

Đây là phát hiện quan trọng nhất của đợt kiểm chứng, và nó đảo ngược một giả định
của chính kế hoạch này. Bằng chứng lúc **phát hiện ra** — từng dòng:

| mắt xích | file:line (trước khi nối) | nói gì |
|---|---|---|
| `request_failure_with_cost` — lối vào thật của G3.3 | `request_recovery.rs:371-377` | nhận `FailureCost` + `DeadTimeVerdict` |
| lời gọi duy nhất trong production | `execution_loop.rs:602` | gọi **`request_failure`**, không phải `..._with_cost`, và **không truyền cost lẫn verdict nào** |
| shim bị gọi | `request_recovery.rs:430-448` | tự chế ra `FailureCost { elapsed_ms: 0, turn_waste_ms: 0, cause: Deadline }` + `DeadTimeVerdict::Proceed` |
| hệ quả cho suy giảm | `request_recovery.rs:59-65` | `decay_evidence_ms(0)` → `None`, vì `0 < RETRY_ALLOWANCE_MS`. Nên `decay_from_ms` **luôn là `None`** |
| hệ quả cho sổ sách | `ledger.rs:653-726` | `charge_dead_time` chỉ được gọi từ test trong `ledger.rs` |

⇒ Ở production: **dead time không bao giờ được ghi**, **veto không bao giờ bắn**,
**deadline không bao giờ suy giảm**. Đường G3 chạy đúng bằng `max_request_timeouts`
đếm số lần — tức là **đúng cái mà G3 sinh ra để thay**.

Đây không phải lỗi sót mà là **lựa chọn có chủ ý**, và tác giả G3 đã tự ghi lại
tại `request_recovery.rs:426-429`:

> *The pre-G3 view: the same rules with the time axis absent, which is exactly
> the count-only bound that shipped. Kept so `execution_loop.rs` keeps compiling
> until it passes the cost and the ledger's verdict; delete it with that
> migration.*

**109 test xanh mà vẫn bất hoạt.** `cargo test -p wind-agent --locked` →
109 passed, 0 failed. Toàn bộ trục thời gian có test. **Nhưng test chỉ chứng minh
hàm đúng, không chứng minh hàm chạy** — và mutation test chứng minh điều đó.

#### Đã nối (2026-09-27) — và mutation test chứng minh lần này có tác dụng

Bốn bước còn lại đã làm xong:

1. `TurnOutcome::Failed` mang thêm `elapsed_ms` (`execute_turn.rs:37-48`), lấy từ
   `started.elapsed()` ở cả hai chỗ dựng (`failure_commit.rs:57`,
   `response_commit.rs:212`) — vì lúc dựng outcome thì bản ghi request còn chưa ghi,
   loop không có đồng hồ nào khác cho request vừa mất.
2. `execution_loop` giữ một `BudgetLedger` cho turn, khoá theo `TaskId` lấy từ
   `turn_id` (đổi tiền tố `trn_`→`tsk_`) để số liệu truy được về đúng turn đã đốt nó.
3. Chỗ quyết định gọi `ledger.charge_dead_time(...)` rồi đưa verdict thật vào
   `request_failure_with_cost`. Shim `request_failure` **đã xoá** (giữ lại dưới
   `#[cfg(test)]` cho đúng test ghim hành vi đếm-số-lần), và
   `derived_request_timeouts` cũng đã xoá vì chỉ là wrapper thừa.
4. `last_failure_elapsed_ms = recovery.decay_from_ms` mang sang lần lặp sau.

**Hạn mức không phải con số tôi tự chọn**: `BudgetAccount::new` suy ra nó từ
`DEAD_TIME_SHARE` = 3/10 `max_wall_ms` (`ledger.rs:85-86, 119-121`) ⇒ **270 s** với
budget 15 phút mặc định. Nó di chuyển theo budget thay vì thành hằng số thứ hai.

**Bằng chứng nó chạy — mutation test:**

```text
the_dead_time_budget_stops_a_turn_before_the_failure_count_is_spent ... FAILED
```

Bỏ đúng nhánh gọi `charge_dead_time` thì **đúng một** test đỏ, và **109 test cũ
không bắt được**. Đó chính xác là lỗ hổng đã lỡ một lần. Thông điệp thật khi veto
bắn:

```text
model requests burned 400 ms of dead time in this turn, at or over the 300 ms
allowance, so no further request is dispatched (max_request_timeouts = 3 was
not reached first); last: fake provider timeout
```

**Còn thiếu, và nói thẳng:** mắt xích `decay_from_ms` **không có test nhanh nào
chạy hằng ngày** — một lần suy giảm đòi một failure ≥ `RETRY_ALLOWANCE_MS` (60 s)
thật, mà con số đó đến từ `Instant` thật. Test tương ứng
(`a_retry_decays_its_deadline_from_what_the_last_request_burned`) được viết và
đánh dấu `#[ignore]` để chạy có chủ ý, **không xoá** — vì đó là test duy nhất phủ
đúng hai dòng mang `decay_from_ms` sang lần lặp sau. Chạy:

```text
cargo test -p wind-agent --locked --test request_liveness -- --ignored --test-threads=1 a_retry_decays
```

**Đã chạy thật một lần — xanh, 244 s:**

```text
running 1 test
test a_retry_decays_its_deadline_from_what_the_last_request_burned ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 244.00s
```

Tức một failure 61 s thật trao cho lần sau **đúng 60 000 ms** — bằng sàn allowance,
đúng một nửa, chứ không phải 61 s lần nữa. **G3.1 có bằng chứng thật, không phải suy
luận.** 244 s vì turn thử lại bốn lần trước khi bound số lần (3) chặn.

`wind-agent` hiện **110 passed, 0 failed, 1 ignored** (chạy thường).

**Cổng:** `analyze_run.py` cho `waste%` ≤ 30 % trên cả hai route, và **median thời
gian request thất bại ≤ 60 s** (hiện: 78,9 s in_process, 141,2 s router). Cổng này
**chưa đo** — cần một lần chạy benchmark thật.

### G2 — Tách `saw_activity` khỏi "có output nhìn thấy"

| # | việc | file:line |
|---|---|---|
| G2.1 | Tách `saw_activity()` (bất kỳ delta nào → quản lý idle) khỏi `saw_visible_output()` (text/tool → quản lý first-token) | `assembler.rs:120-124, 221-300` |
| G2.2 | Nhánh first-token chuyển sang `saw_visible_output` | `attempt.rs:173-180` |
| G2.3 | Làm lại test invariant đang ghim hành vi cũ, ở **cả hai** implementation | `wind-model/tests/stream_invariants.rs:237-264`, `wind-router/src/timeout.rs:546-584` |
| G2.4 | Đồng bộ `is_meaningful_event` của router về cùng ngữ nghĩa (bỏ `UsageUpdate`, giữ `ToolCallCompleted`) | `timeout.rs:175-184` |

**Cổng:** đo được phân bố TTFT thật (cần G0), rồi đặt `first_token_timeout_ms`
theo **p99** của phân bố đó — không đặt theo một con số đơn lẻ như P40 đã làm
với 263,6 s.

### G2.4 — Cùng phép tách, áp cho `wind-router`

`wind-router` có **bản sao** của lỗi G2, và bản sao này **đang chạy** (khác
`wind-model`, nơi nhánh first-token là code chết). Sửa xong.

| # | việc | file:line | trạng thái |
|---|---|---|---|
| G2.4.1 | `is_meaningful_event()` giữ nguyên nghĩa cho **idle**; thêm `is_visible_output_event()` cho **first-token** | `timeout.rs:195-204, 216-226` | xong |
| G2.4.2 | Cờ thứ hai `first_visible_output_at_utc`, set trong `observe()`, có accessor đọc được | `timeout.rs:254, 300, 324-327, 336` | xong |
| G2.4.3 | `evaluate()`: arm first-token đổi từ `None if …` sang **`_ if first_visible_output_at_utc.is_none()`** | `timeout.rs:360-378` | xong |
| G2.4.4 | `TimeoutKind::FirstMeaningfulEventTimeout` → `FirstVisibleOutputTimeout` (`as_str()` → `"first_visible_output_timeout"`) | `timeout.rs:64, 78, 88` | xong |
| G2.4.5 | `TimeoutDiagnostics` thêm field, `#[serde(default)]` ⇒ payload cũ vẫn deserialize | `timeout.rs:412, 443-446, 473` | xong |

**Vì sao `_` chứ không phải `None` là mấu chốt.** Arm cũ là
`None if elapsed >= profile.first_meaningful_event_timeout_ms` trên
`last_meaningful_monotonic_ms`. Một `ReasoningDelta` duy nhất đã đặt cờ đó, nên arm
first-token **chết vĩnh viễn với mọi model reasoning** — đúng bệnh G2, ở tầng
router. Đổi thành `_` với điều kiện cờ visible là cùng một lỗi, cùng một cách sửa,
đã kiểm chứng độc lập ở `wind-model`.

**Hợp đồng wire: giữ key cũ làm canonical.** `TimeoutLayer` derive
`Deserialize` với `deny_unknown_fields`, nên tên key là hợp đồng. Key cũ
`service.timeouts.first_meaningful_event_timeout_ms` đang được **4 nơi ngoài crate**
dùng (`fixtures/router_live_smoke/router.json:5`, `tests/system/p04_desktop_alpha.rs:136`,
`docs/operations/router_configuration.md:167,175,224`, và
`benchmark_runs/harness/wind_harbor/wind_agent.py:378`). Nơi thứ tư mới phát hiện
muộn và là nơi nguy hiểm nhất: chính harness benchmark sinh key này, nên một đổi tên
cứng sẽ làm `router.json` của mọi trial **hỏng lúc khởi động**, đúng kiểu lỗi
`unknown field` mà chính lần sửa đầu tiên đã gây ra (xem dưới). Nên field Rust đổi
tên, key JSON giữ nguyên, alias mới được chấp nhận thêm:
`#[serde(rename = "first_meaningful_event_timeout_ms", alias = "first_visible_output_timeout_ms")]`
(`schema.rs:94-95`). Có test chứng minh cả hai cách viết đều hợp lệ.

**Một bug do chính lần sửa này gây ra, đã bị test bắt — kể lại vì nó dạy cách đọc
lỗi.** Lần đầu đặt `alias` trên field đã đổi tên, tức alias trùng chính tên field
⇒ no-op, key cũ bị `deny_unknown_fields` chặn. Hậu quả: 4 test
`p02_budget_crash` FAIL với *"router never became healthy"* — trông **y hệt**
flake socket/`os error 216` mà brief cảnh báo, nhưng không phải. Test
`the_first_token_bound_accepts_both_config_spellings` bắt được ngay với
`unknown field 'first_meaningful_event_timeout_ms'`. Đã sửa bằng `rename` + `alias`.

#### ⚠️ Đây là thay đổi hành vi có thể **giảm điểm**, và cần bạn quyết

`first_visible_output_timeout_ms` mặc định là **45 000** (`timeout.rs:136`). Trước
G2.4, con số đó **không có hiệu lực** với model reasoning (xem trên). Sau G2.4, nó
có:

> **Một model reasoning suy nghĩ hơn 45 s trước token nhìn thấy đầu tiên sẽ bị giết
> — trước đây không.**

Đây đúng là ngữ nghĩa G2 muốn, nhưng nó biến 45 s từ "con số chết" thành "con số
phải chọn theo lớp model", và **chưa ai chọn**. Hai điều làm nó tốn kém hơn vẻ ngoài:

1. `ProviderErrorKind::Timeout` → `RetryDirective::RETRY_THEN_SWITCH`
   (`wind-model/src/domain/error.rs:178-180`) ⇒ mỗi lần bị giết là một lần **thử
   lại có trả tiền** rồi mới đổi route.
2. Con số đúng lấy từ **phân bố TTFT đo được** — mà đó chính là cổng nghiệm thu của
   G0, **chưa chạy** (cần một trial live).

**Không nên coi G2.4 là đã xong cho tới khi số 45 s được thay bằng số đo.** Số đó
chỉ có được sau khi cổng nghiệm thu G0 chạy (mục G0) — cần một trial live, tốn tiền
và thời gian thật.

#### Test bị nới — bốn cái, đều có lý do ghi lại

| test | sửa | vì sao |
|---|---|---|
| `continuous_reasoning_past_the_legacy_120s_cap_completes` | first-token 10 s → 300 s | Tiền đề của test (130 s reasoning, không token nhìn thấy) **chính là** case split mới phải bắn |
| `attempt_ceiling_stops_an_endlessly_progressing_stream` (integration) | 1 s → 5 s | Luồng toàn reasoning; nếu không nâng thì bound first-token bắn trước attempt ceiling và test không còn đo cái nó cần đo |
| `attempt_ceiling_bounds_an_endlessly_progressing_stream` (unit) | 5 s → 30 s | Cùng lý do |
| `reasoning_deltas_are_progress_and_reset_the_idle_counter` | tách thành `reasoning_deltas_reset_the_idle_counter` + 3 test mới | Bản cũ **ghim đúng cái bug**: khẳng định reasoning *"keeps the stream alive past the first-event bound"*. Phần đó bỏ có chủ đích; **phần idle-reset giữ nguyên vẹn** |

Không xoá test nào, không tắt test nào.

**Kiểm chứng lại từng dòng bằng cách mở file, không tin báo cáo sub-agent.** Mọi
`file:line` dưới đây tôi đã tự đọc lại:

| tuyên bố của sub-agent | kết quả |
|---|---|
| `is_meaningful_event` giữ nguyên 5 variant | đúng — `timeout.rs:195-204`, `matches!` đúng 5 nhánh, có `ReasoningDelta` |
| `is_visible_output_event` mới, 4 variant, **không** Reasoning | đúng — `timeout.rs:216-226` |
| export ở `lib.rs:122-125` | đúng — `lib.rs:122-124` |
| cờ `first_visible_output_at_utc` / `last_visible_output_monotonic_ms`, accessor | đúng — `:254`, `:257`, set tại `:300, :323-328`, accessor `:336` |
| arm first-token dùng `_` chứ không phải `None` | đúng — `:372-373`, và lý do trong comment khớp |
| `TimeoutKind::FirstVisibleOutputTimeout` + `as_str()` mới | đúng — `:64`, `:78`, `:88` |
| `schema.rs:94-95` `rename` + `alias` | đúng — đọc nguyên văn ở `production/schema.rs:93-96` |
| không crate nào khác dùng `TimeoutKind`/`TimeoutProfile` | đúng — `grep` toàn repo, trừ `wind-router`, **0 hit** |
| 4 nơi ngoài crate viết key JSON cũ | đúng — `fixtures/router_live_smoke/router.json:5`, `tests/system/p04_desktop_alpha.rs:136`, `docs/operations/router_configuration.md:167,175,224`, `benchmark_runs/harness/wind_harbor/wind_agent.py:378` |
| `assembler` bỏ qua `ToolCallCompleted` | đúng — `wind-model/src/streaming/assembler.rs:303-305` |
| clippy: chỉ một `redundant guard` có sẵn ở `quota_scope.rs:59` | đúng **cho `src/`**; nhưng `cargo clippy --all-targets` còn 2 cảnh báo nữa ở `tests/router_provider_status_faults.rs:95` và `tests/router_stream_protocol_faults.rs:74` — thuộc session khác, không phải G2.4 |
| báo cáo: "`docs/operations/router_configuration.md` chưa biết alias mới" | **sai** — file đã mô tả alias ở `:229-236` từ trước, gần như nguyên văn câu của sub-agent |
| báo cáo: `the_first_token_bound_accepts_both_config_spellings` ở `router_production_config.rs:434` | test có thật và là mới (0 hit ở HEAD) nhưng ở **dòng 448** |

#### Cổng G2.4.3 — mutation test (tự chạy, không tin báo cáo)

Đổi đúng một ký tự ở `timeout.rs:372`, `_ if` → `None if`, tức đưa arm
first-token về đúng hình thức cũ đã chết với model reasoning:

```text
test timeout::tests::reasoning_only_stream_dies_of_the_first_visible_output_bound ... FAILED
test result: FAILED. 42 passed; 1 failed          (unittests src/lib.rs)
test a_reasoning_only_stream_dies_of_the_first_visible_output_timeout ... FAILED
test result: FAILED. 11 passed; 1 failed          (tests/router_stream_timeouts.rs)
```

**Đúng hai test đỏ, và đúng là hai test mà report nêu làm bằng chứng cốt lõi**;
277 test còn lại vẫn xanh. Nghĩa là `_` là load-bearing và hai test đó là thứ giữ
nó — không phải một chi tiết kiểu. File đã khôi phục byte-identical (`diff -q`).

**Về thứ tự ưu tiên.** Idle vẫn được hỏi trước, nên một luồng phát đúng một
`ReasoningDelta` rồi im luôn báo `StreamIdleTimeout`, không phải
`FirstVisibleOutputTimeout`. Đây là chủ ý — lúc đó idle cũng sai và "stall" mới là
thông tin hành động được — và nó được ghi ở `timeout.rs:361-362`.

### G4 — Phân loại lỗi đúng

| # | việc | file:line (sau khi sửa) | trạng thái |
|---|---|---|---|
| G4.1 | Gán `last_error` **trước** khi `continue` sang lần thử kế tiếp — một dòng, sửa tận gốc mục 3.1 | `dispatch.rs:372` | xong |
| G4.2a | Chuỗi 4 nhánh ở chỗ báo exhausted: all-denied → **nguyên nhân thật** → budget rejection → rỗng | `dispatch.rs:439-462` | xong |
| G4.2b | `BudgetRejection::DeadlineExceeded` phải ra `Timeout`, không phải `ServiceUnavailable` | `budget.rs:85-97` | xong |
| G4.3 | `attempt.rs` phân biệt ba ngõ timeout (deadline / first-token / idle) thay vì dùng chung `"model request timeout expired"` | `attempt.rs:57-70` | xong |
| G4.4 | HTTP 504 của provider gateway là hạ tầng tạm thời, được thêm lượt thử | `dispatch.rs:395-398`, `:492-494` | xong |

**Số đo lại, không dùng con số của bản thảo.** Bản thảo ghi cổng này là
*"12/16 request thất bại của in_process"*. Đếm lại trên **toàn bộ** 204 DB còn
trong `benchmark_runs/**/wind-state/wind.db`:

```text
60 x kind=SERVICE_UNAVAILABLE  code=PROVIDER_INTERNAL
     msg='provider routes exhausted: overall request deadline exceeded'
```

60 dòng, **tất cả cùng một cặp kind/code/message**. 12/16 của in_process chỉ là
một phần nhỏ của cùng một lớp lỗi.

#### Cổng G4.1 — mutation test (tự kiểm, không tin báo cáo)

Bỏ đúng một dòng `last_error = Some(failure.error.clone())` (`dispatch.rs:372`) thì
**2 test đỏ**:

```text
g4_1_exhaustion_reports_the_failure_that_caused_it ... FAILED
g4_2_budget_veto_does_not_overwrite_the_root_error ... FAILED
```

Khôi phục lại → `wind-model` **205 passed, 0 failed**. G4.1 gánh thật, không phải
test trang trí. (5 test mới nằm ở `tests/dispatch_error_classification.rs`.)

#### Một tiền đề trong bản thảo bị đính chính — G4.4

Bản thảo viết *"hiện không retry"*. Sai một nửa: 504 **đã** sang được candidate
kế tiếp, vì `RetryDirective::RETRY_THEN_SWITCH` vẫn cấp `other_provider` kể cả khi
`retryable = false` (test `g4_4_gateway_504_attempts_the_next_candidate` **xanh
trước** khi sửa). Lỗ hổng thật là **chỉ còn một route**: `openrouter::fail_closed`
(`infrastructure/adapters/wind-adapters/src/providers/openrouter.rs:39-53`) xoá
`retryable` trên `Timeout` vì nó không nằm trong allow-list, việc đó triệt tiêu
`same_route`, và request chết sau **đúng một** lần gửi vật lý — khớp từng byte với
dòng production (`attempts: 1`, `phase: RequestSent`, `retryable: false`).

#### Một test có sẵn đã bị sửa — ghi lại lý do

`model_access_policy.rs::cost11_skipped_paid_candidates_do_not_consume_attempt_budget`
hỏng sau G4.1, vì nó **hard-code đúng cái thông điệp bịa mà G4.1 xoá**:

```diff
-    assert!(error.error.message_safe.contains("total attempt budget"),
-        "the free retry consumed the budget: {}", ...)
+    assert_eq!(error.error.kind, ProviderErrorKind::Connection, ...)
```

Đã kiểm lại toàn bộ thân test: claim mà nó bảo vệ là **Group H — candidate bị bỏ
qua không tiêu một đơn vị ngân sách thử**, và claim đó **còn nguyên** —
`port.calls("free-a") == 1`, `port.calls("paid-b") == 0`, `paid.skipped`,
`paid.attempt == 0`, `paid.access_skip_reason == PaidNotAuthorized` đều không
đổi. Chỉ có assertion về *thông điệp tổng kết* bị thay bằng assertion về *nguyên
nhân thật*. Không xoá test, không tắt test, không nới assertion.

**Cổng:** **0** dòng `PROVIDER_INTERNAL` nào có message chứa
`"deadline exceeded"`. Hiện: **60** dòng (đếm lại trên toàn bộ DB, xem trên).

### G5 — Đường hoàn tất khi hết giờ

| # | việc | file:line | trạng thái |
|---|---|---|---|
| G5.1 | Khi `budget_stop_reason` báo hết giờ, chạy một probe verification trước khi `fail()` | `execution_loop.rs:465-480` (nhánh gọi), `:844-974` (`probe_deadline`) | **xong về code** — trước đây gọi thẳng `self.fail`. Nay đã mở khoá: G3 đã đổi chữ ký `request_recovery.rs`, không còn chặn |
| G5.2 | Dùng `VerificationState::INCONCLUSIVE` sẵn có, **không** thêm biến thể `UNVERIFIED` như `agent-optimization-plan.md:85` đề xuất — thêm biến thể mới sẽ phải đổi CHECK constraint ở `migrations/sqlite/0004_tool_runtime.sql:113-114` | `execution_loop.rs:1221-1231` (`enum DeadlineProbe`), `:1255-1261` (`classify_probe`) | **xong** — tôi đã mở `migrations/sqlite/0004_tool_runtime.sql:113-114` và xác nhận constraint liệt kê đúng 5 chuỗi `NOT_STARTED/RUNNING/PASSED/FAILED/INCONCLUSIVE`; `VerificationState` ở `domain/state.rs:109-118` cũng đúng 5 biến thể, và `grep UNVERIFIED migrations/sqlite/*.sql` không ra gì |
| G5.3 | Sửa adapter: exit code 70 (wall-clock) không nên ném `NonZeroAgentExitCodeError` khi turn có kết quả dùng được | `wind_agent.py:991` | **xong** |

**Cổng:** `verification_runs > 0` trên **mọi** trial kết thúc vì hết giờ; adapter
trả report cho **10/10** trial thay vì 9/10. **Cổng này CHƯA chạy** — cần 10 trial
thật có provider, tốn tiền. Trạng thái G5.1/G5.2 ở trên là "xong về **code**", không
phải "đạt cổng".

#### G5.1 — đường probe, và cái nó cố ý **không** làm

Bốn nhánh của `probe_deadline` (`execution_loop.rs:844-974`), mỗi nhánh `return`
khỏi `execute` — cấu trúc này khiến "không lặp lại" là điều không thể vi phạm, chứ
không phải kỷ luật:

| tình huống | dòng | kết quả |
|---|---|---|
| không có verifier | `:863-872` | `warn` `verification.deadline_probe_inconclusive` (`cause = "no verifier configured"`), `Ok(None)` → fail với lý do hết giờ |
| không có plan | `:873-884` | `warn` (`cause = "no verification plan available"`), `Ok(None)` |
| verifier trả `Err` | `:909-924` | `warn` kèm `error = %error.message_safe`, `Ok(None)` — **không nuốt lỗi** |
| `Failed` / `Inconclusive` | `:972` | `Ok(None)` → fail, **giữ nguyên lý do hết giờ** |
| `Complete` | `:944-971` | `finalize(TurnState::Completed, None)` + `CodingOutcome::Completed` |

Ba điều thiết kế đáng ghi, vì chúng là thứ phân biệt cách làm này với cách làm
thông thường:

- **Probe dùng chung đúng cái plan mà đường hoàn tất sẽ chạy.** `completion_plan()`
  (`:802-829`) được tách ra từ `try_complete` (`:993` gọi nó), và probe gọi **cùng hàm
  đó** (`:874`). Một probe chạy plan khác với plan mà turn sẽ hoàn tất thì đang trả
  lời một câu hỏi không ai hỏi.
- **Cố tình không đi qua verdict cache (P15.3)** — comment ở `:900-902`. Cache là
  bằng chứng về một thời điểm trước; probe cần bằng chứng về workspace **tại lúc hết
  giờ**.
- **Token riêng + watchdog.** `probe_cancel` tách khỏi token của caller (`:890`),
  watchdog `:892-898` / `:1267-1281` hủy probe khi hết `DEADLINE_PROBE_BUDGET_MS`
  **hoặc** caller bị hủy. Nhánh hậu-probe `:950-959` là lưới an toàn thứ hai cho
  trường hợp verifier **bỏ qua** token — không có nhánh đó thì một verdict đến
  muộn biến một turn đã hủy thành `Completed`.

**Ràng buộc G03 §49:** probe chạy *ngoài* mọi storage transaction — `verifier.run`
(`:903`) là lời gọi port thuần. **Cần nói rõ: đây là đọc code, chưa phải test.** Tôi
chưa trace sâu `AgentRuntime::finalize_turn` / `persist_working_set` để có bằng
chứng máy, nên chưa đủ điền vào `docs/architecture/invariant-traceability.md`.

#### G5.1 — test mới và bằng chứng chúng thật sự giữ code

**18 test mới**: 6 unit test trong `execution_loop.rs:1362,1389,1408,1421,1434,1452`
và 12 integration test trong file mới `agent/wind-agent/tests/deadline_probe.rs`
(1278 dòng). Tổng `wind-agent` đi từ **110 → 128**, `cargo test -p wind-agent
--locked -- --test-threads=1` → **128 pass / 0 fail / 1 ignored, exit 0**.

`AGENTS.md` yêu cầu không tin tóm tắt sub-agent, nên tôi tự chạy lại **hai mutation**
trong số bảy mà sub-agent báo cáo — cả hai khớp **chính xác** cả tên test lẫn con số:

| mutation | kết quả tôi tự đo |
|---|---|
| M1: `if out_of_time` → `if false && out_of_time` (tắt hẳn probe) | **7 đỏ**, toàn bộ trong `deadline_probe.rs`: `a_turn_out_of_wall_clock_completes_when_the_probe_passes`, `a_failing_probe_keeps_the_wall_clock_reason`, `a_probe_that_cannot_run_keeps_the_wall_clock_reason_and_is_not_swallowed`, `a_probe_that_never_returns_is_cut_off_by_its_own_budget`, `the_probe_runs_the_plan_the_completion_path_would_have_run`, `a_cancellation_during_the_probe_ends_it_before_the_budget`, `a_cancellation_during_the_probe_beats_a_passing_verdict` — `test result: FAILED. 5 passed; 7 failed` |
| M5: `Some(result) if result.is_pass()` → `Some(result)` (bất kỳ verdict nào cũng coi là hoàn tất) | **4 đỏ**: 2 unit (`a_probe_that_never_executed_its_required_check_does_not_complete_the_turn`, `only_a_fully_executed_passing_probe_completes_the_turn` — lib `87 passed; 2 failed`) + 2 integration (`a_failing_probe_keeps_the_wall_clock_reason`, `a_probe_that_never_returns_is_cut_off_by_its_own_budget` — `10 passed; 2 failed`) |

Cả hai lần đều `cp` ngược từ bản gốc và `diff -q` xác nhận **byte-identical**; chạy
lại sau khi khôi phục → 128 pass / 0 fail. `cargo check -p wind-runtime --locked`
→ `Finished`, exit 0 (đáng kiểm vì `runtime/wind-runtime/Cargo.toml:15` khai
`wind-agent.workspace = true`). `cargo clippy -p wind-agent --locked` → đúng
**2 cảnh báo, cả hai có sẵn và ngoài file sửa**: `failure_commit.rs:25:5` và
`response_commit.rs:25:5`, đều `too_many_arguments` (8/7 và 9/7).

Một chi tiết đáng ghi vì nó cho thấy sub-agent **không** bịa: sub-agent tự báo cáo
M2 làm **treo vô hạn** một unit test (`the_probe_watchdog_cancels_the_probe_when_the_caller_cancels`,
>20 phút), và vì vậy phải `--skip` nó trong các lần mutation sau. Tôi chưa tái lập
đúng cái treo đó, nên ghi đây là **điển hình do sub-agent quan sát trực tiếp**, không
phải do tôi kiểm lại.

#### G5.1 — con số 90 s là **suy luận từ tài liệu, không phải đo**

`DEADLINE_PROBE_BUDGET_MS = 90_000` (`:90`) được chọn vì G6.2 cần 120 s margin
teardown, chứ **chưa** có trial benchmark nào đo xem một verification check thật có
kịp trong 90 s. Có builder công khai `with_deadline_probe_budget` (`:274-280`) để
chỉnh nếu cần, không phải sửa code. Tương tự: chưa biết `VerifierPort` thật có tôn
trọng `CancelToken` không — test chỉ dùng `FakeVerifier`. Nếu adapter thật bỏ qua
token thì watchdog chỉ còn tác dụng hết ngân sách, và đó là lý do nhánh hậu-probe
tồn tại.

### G6 — Nâng ngân sách thời gian (làm sớm, không phải cuối cùng)

Đảo thứ tự so với báo cáo gốc, theo mục 1.4. **Cả hai đã có trong cây** từ trước —
bảng cũ ghi chúng là việc chưa làm, đã sửa:

| # | việc | file:line | trạng thái |
|---|---|---|---|
| G6.1 | `--agent-timeout-multiplier 2.0` | `run_bench.ps1:21` (khai báo), `:117` (truyền vào `$harborArgs`), `:133` (in ra log) | **xong** |
| G6.2 | `max_wall_ms` 780000 → **1380000** | `wind_agent.py:495`, giải thích ở `:86-90` | **xong** |

**Vì sao 1380 s chứ không phải 1500.** Harbor giải deadline agent bằng
`min(task.timeout_sec, max_timeout_sec) * multiplier` (`harbor/trial/trial.py:491-494`).
Trong 204 trial đã lưu, `agent.max_timeout_sec` là `null` ở **mọi** trial, nên
`min` không cắt. Ràng buộc là deadline **nhỏ nhất** của bộ task, không phải lớn nhất:

| task | `task.toml [agent] timeout_sec` | × 2,0 |
|---|---|---|
| `overfull-hbox` | 750 | **1500 s** |
| `cancel-async-tasks`, `extract-elf`, `gcode-to-text`, `query-optimize`, `sqlite-db-truncate` | 900 | 1800 s |
| `dna-assembly`, `dna-insert`, `feal-differential-cryptanalysis` | 1800 | 3600 s |
| `circuit-fibsqrt` | 3600 | 7200 s |

Wind phải kịp **kết thúc và ghi report trước khi** harbor giết trial, nên
`max_wall_ms` phải **nhỏ hơn** 1500 s chứ không lớn hơn. 1380 s = 1500 − 120 s
margin teardown, khớp với cặp 900/780 cũ.

Lưu ý: `run_bench.ps1:18` viết "750s for overfull-hbox and 900s for most tasks" —
con số 900 đúng với 5/10 task nhưng bỏ sót 1800 và 3600. Không ảnh hưởng kết quả
(vì `min` lấy task nhỏ nhất) nhưng nên sửa cho khỏi gây nhầm.

**Cổng:** **0** `AgentTimeoutError`; 10/10 trial có `wind` report. Cổng này **chưa
chạy** — adapter `0.7.0` tự ghi rõ ở `wind_agent.py:89-90` rằng run dùng cấu hình
này *không so sánh được* với số P34 đã ghim và phải báo cáo riêng.

> ⚠️ **Cả `run_bench.ps1` và `wind_agent.py` đều nằm trong `benchmark_runs/`, mà
> thư mục này bị loại bằng `.git/info/exclude:10` — tức KHÔNG được version control.**
> Đã kiểm bằng `git check-ignore -v`. Hệ quả: G6 "đã xong" chỉ đúng với máy này; máy
> khác pull repo sẽ không có hai file đó, và cổng nghiệm thu G6 không tái lập được
> từ repo. Đây cũng là lý do dễ hiểu vì sao bảng cũ ghi G6 là chưa làm — người đọc
> plan từ repo không nhìn thấy hai file ấy. Nên quyết định: hoặc bỏ `/benchmark_runs/`
> khỏi exclude, hoặc chuyển harness ra ngoài nó. **Chưa tự quyết** — đây là thay đổi
> đáng kể về cách repo tổ chức.

### G7 — Canary phải bắt được trial chết

**Đã có trong cây từ trước** — bảng cũ ghi `verify_canary.py:47-51` là `finished =
completed`, nhưng code hiện tại đã tách rồi. Đã kiểm chứng lại từ đầu:

| # | việc | file:line | trạng thái |
|---|---|---|---|
| G7.1 | Tách `finished` khỏi `errored` | `verify_canary.py:90-91` | **xong, có sẵn** |

**Vì sao phải là phép trừ, không phải hai số rời.** Đã mở harbor thật
(`harbor/models/job/result.py`, CLI 0.23.0), hàm `JobResult.increment`:
`self.n_completed_trials += 1` chạy **vô điều kiện cho mọi trial**, rồi mới vào
nhánh `if trial_result.exception_info is not None:` để tăng `n_errored_trials`;
`n_cancelled_trials` tăng **bên trong** nhánh đó. ⇒ `cancelled ⊆ errored ⊆
completed`, lồng nhau chứ không rời nhau. Dùng `completed` một mình là lý do canary
từng xanh cho một job có trial chết.

Dữ liệu thật khớp: `harbor-jobs/a-mimo-10/result.json` có `n_completed_trials = 10`,
`n_errored_trials = 1`, `n_cancelled_trials = 0`,
`exception_stats = {"AgentTimeoutError": ["overfull-hbox__TxMYFzd"]}`.

**Cổng: ĐẠT — tôi tự chạy, không dùng số của sub-agent.**

```text
python verify_canary.py harbor-jobs/a-mimo-10      # verdict FAIL, finished=9, errored=1, exit 1
python verify_canary.py harbor-jobs/a-liveness-1b # verdict PASS, finished=1, errored=0, exit 0
```

Ngoài `finished`, canary còn chặn ở `verify_canary.py:140-146` với thông điệp nêu
tên từng trial chết. Các kiểm tra cũ (capacity `requested/scheduled/started/finished`,
`missing`/`unexpected`/`duplicates`) còn nguyên ở `:148-169`.

⚠️ **Ghi chú để đọc trước khi tin tên biến.** `verify_canary.py:74` lấy `started`
từ `n_total_trials`, mà harbor đặt bằng `len(self._trial_configs)`
(`job.py:988`) — nên nó thực chất là **số trial đã lên kế hoạch**, luôn bằng
`scheduled`, và nhánh `scheduled != started` yếu hơn tên gọi gợi ý. May là nhánh
`started != finished` vẫn bắt được trial chết. **Chưa sửa** — cần thêm việc.

**Chưa kiểm chứng:** exit code 3 của runner (`run_bench.ps1:151-160`) khi canary đỏ
chưa quan sát thực tế, chỉ đọc code — cần một benchmark thật, mà task cấm.

### G8 — Đo chi phí router (không sửa gì cho tới khi đo xong)

Mục 3.9. Chạy **song song** với G0 vì cùng một nguyên nhân gốc: thiếu đo lường.
Không sửa router trước khi có số.

| # | việc | chi phí | trạng thái |
|---|---|---|---|
| G8.0 | `tracing-subscriber` + `fmt().init()` trước `block_on`, chạy với `RUST_LOG=wind_router=debug` | 2 dòng + 1 dependency | **xong** — `main.rs:48` gọi `init_tracing()`; bật **chỉ khi** `RUST_LOG` có mặt, dùng `try_new`/`try_init` |
| G8.1 | Đo p50/p90 của 4 endpoint **đã có sẵn**, cùng host, loopback, **không** chạy song song workload | không đụng Rust | **xong** — 12 000 mẫu/endpoint; tôi tự chạy lại 400 mẫu, trùng trong nhiễu |
| G8.2 | Phép tương phản đĩa | không đụng Rust | **xong theo cách khác** — tmpfs không có trên máy này và sẽ cho kết quả bằng cấu trúc; dùng SQLite thuần file vs `:memory:` |
| G8.3 | Bọc `RequestStore::lock()` | `persistence.rs:107-111` | **không làm, và có bằng chứng không nên làm** — G8.3-a đo xong, xem bên dưới |

**Cổng: KHÔNG ĐẠT, và không phải vì thiếu số.** Đối tượng cần đo không tồn tại.
Cổng viết "gán 2,5 s cho từng thành phần **hoặc** kết luận rõ là chưa tách được" —
kết luận rõ là: **2,5 s không phải phép đo của router** (mục 3.9), và cái nó đo được
(`count_non_terminal` quét index trong `BEGIN IMMEDIATE`) nhỏ hơn 2,5 s **56 lần**.

**G8.3 thu hẹp lại, và bước đầu tiên không đụng Rust.** Số đo hiện tại cho thấy
tranh chấp ở đường đọc bằng 0 — nhưng cả đợi đó là đo **không workload song song**,
đúng như plan yêu cầu. Nên:

1. **G8.3-a — ĐÃ LÀM. Xem bên dưới. Kết luận: KHÔNG nên sửa `persistence.rs`.**
2. G8.3-b: bọc `RequestStore::lock()` (`persistence.rs:107-111`) để tách thời gian
   chờ vs giữ. Có **31 call site** (`persistence.rs` 27 + `persistence/quota_window.rs` 4)
   nên bọc hết là việc không nhỏ — thu hẹp còn 3 điểm nóng đã biết là nóng
   (`count_non_terminal`, `insert_request_bounded`, `append_event`). Phát ở
   `debug`; subscriber đã có (G8.0) nên **không cần thêm dependency**.
3. G8.3-c: partial index `WHERE state NOT IN (...)` cho `count_non_terminal` —
   chính comment H1 (`schema.rs:40-58`) đã tự đề xuất; rút quét từ 6,3 ms xuống
   O(live rows).

**Không đề xuất** đổi `Mutex<Connection>` thành connection pool: số đo hiện tại
không chứng minh cần, và đó là thay đổi kiến trúc.

#### G8.3-a — ĐÃ ĐO. Mutex bão hoà, nhưng trần của nó là 3,5 ms

Router **bản release** (`cargo build -p wind-router --release`), backend scripted
(tức không có provider thật, không có API key, không tốn tiền), loopback, DB seed
**50 000 dòng terminal** — đúng trần retention. Endpoint đo là `GET /health/ready`
(`http.rs:459-460` → `active_count()` → `count_non_terminal()`), tức là endpoint rẻ
nhất vẫn cầm `RequestStore::lock()`.

**Hai nhiễu phải loại trước khi đọc số:**

- **Bản debug không dùng được.** Đo lần đầu ra p50 26 ms cho `/health/ready`, gấp
  100 lần con số 260 µp mà G8.1 từng ghi — vì đó là `target\debug`. Mọi số dưới đây
  là release.
- **Số ở 1 client bị nhiễu TCP.** `/health/live` (control, **không** cầm lock, không
  chạm store — `http.rs:452-453` chỉ trả `StatusCode::OK`) ra **p50 15,16 ms** ở 1
  client nhưng **1,03 ms** ở 2 client. Tuần tự chậm hơn song song: đúng dấu hiệu
  Nagle/delayed-ACK ở client Python. **Vì vậy đường cong lấy từ 2 → 8 client, không
  lấy từ 1.**

| client | `/health/ready` p50 | `/health/live` p50 | rps ready | store chiếm |
|---:|---:|---:|---:|---:|
| 2 | 16,43 ms | 1,03 ms | 105 | ~3,5 ms |
| 4 | 23,01 ms | 0,65 ms | 179 | ~3,5 ms |
| 8 | 28,32 ms | 1,31 ms | 279 | ~3,5 ms |

Để biết 3,5 ms là của store hay của endpoint, tôi chạy **đúng câu SQL đó** trên
**đúng file DB đó** từ một connection riêng: `p50 3,4746 ms` (n=200) và `3,4978 ms`
(n=2000), kế hoạch `SCAN router_requests USING COVERING INDEX
idx_router_requests_state` — tức quét 50 000 mục index, ~70 ns/mục.

**Hai con số độc lập khớp nhau, và chỉ khớp khi đó là mutex:**

- Trần lý thuyết của một mutex serialize 3,5 ms: `1 / 0,0035` = **285 rps**.
- Đo được ở 8 client: **279 rps** — chạm trần, không vượt.

Con số thứ ba mà tôi từng định viện dẫn (`p50 28,32 ms = 8 × 3,5`) **không phải bằng
chứng độc lập** — nó chỉ là định luật Little trên chính con số 279 rps kia
(`8 / 0,279 = 28,7 ms`). Tôi bỏ nó khỏi lập luận.

Và mô hình "chỉ có mutex" **không** khớp ở 4 client: trần sẽ là 285 rps và p50
4 × 3,5 = 14 ms, nhưng đo được 179 rps / 23 ms. Nên hình dạng thật là *tiệm cận*
mô hình mutex chứ không phải nó.

**Kết luận G8.3-a, và vì sao nó không mở đường cho G8.3-b:**

1. Mutex **có** thật sự là nút thắt khi tải đồng thời — plan viết "phẳng ⇒ vấn đề nằm
   chỗ khác" thì **phẳng là sai**. Đường cong không phẳng.
2. Nhưng trần của nó là **3,5 ms/query**, và store chỉ chiếm ~13–22% thời gian
   endpoint. Một mutex "bão hoà" ở mức 3,5 ms không giải thích 2,5 s/request của
   mục 3.9 — chênh **700 lần**.
3. ⇒ **Không sửa `persistence.rs`.** G8.3-b bọc 31 call site để tách thời gian chờ
   vs giữ sẽ cho ra số liệu tốt, không cho ra tốc độ. G8.3-c (partial index) thì có
   thật — nó rút 3,5 ms khuya xuống O(số dòng live) — nhưng cũng chỉ đáng kể **trên
   4 client đồng thời**, và 10 task benchmark chạy 2 concurrent.

**Một chỗ tôi chưa hoà giải được:** G8.2 ghi p50 4 truy vấn = 24,7 µp trên 50 000
dòng, còn câu `COUNT` đơn ở đây là 3,5 ms — chênh 140 lần, và **cả hai đều là quét
covering index trên cùng cỡ dữ liệu**. Một trong hai phải sai, tôi chưa xác định
được là cái nào vì G8.2 đã bị thu dọn. Đây là lỗ hổng thật trong số liệu G8.

**Không đo được, và vì sao:** TTFT trên dữ liệu thật (`first_token_at` NULL 0/2595) —
giờ đã đo được phần tranh chấp; router ở chế độ production (cần
credential pool và provider thật — task cấm dùng API key). Phép đo G8.2 dùng
stdlib `sqlite3` của Python, chênh vài µp so với `rusqlite` — **số tuyệt đối thì
không phải số của router**, nhưng mọi số HTTP ở G8.1 thì có.
trên dữ liệu thật (`first_token_at` NULL 0/2595); router ở chế độ production (cần
credential pool và provider thật — task cấm dùng API key). Phép đo G8.2 dùng
stdlib `sqlite3` của Python, chênh vài µp so với `rusqlite` — **số tuyệt đối thì
không phải số của router**, nhưng mọi số HTTP ở G8.1 thì có.

**Quan trọng:** kết quả G8 **không** quyết định route nào dùng. Nó chỉ quyết
định có nên giữ router trong đường chính hay không. Với 10 task này, cả hai route
đều tốt, và việc chọn route chưa tới hạn.

---

## 5. Việc không nên làm

- **Không nâng `max_request_duration_ms` ở `wind_agent.py:266` trước G1+G2+G3.**
  Nó là hằng số Python `:142` gắn cứng, không phải hằng số suy ra — và nâng nó
  chỉ làm mỗi lần thất bại tốn nhiều thời gian hơn.
- **Không hạ `first_token_timeout_ms` trước G2.** Không có G2, bất kỳ giá trị nào
  dưới 30 s cũng giết model reasoning đang stream tốt (mục 3.3).
- **Không bắt đầu Phase D (context economics).** Mục 3.7 cho thấy nó không phải
  nút thắt của 10 task này. Giữ ở cuối hàng.
- **Không coi 1/10 so với 2/10 là so sánh được.** n=10 là nhiễu, như báo cáo gốc
  đã tự ghi (`:310-311`).
- **Không sửa `agent-optimization-plan.md:66` theo hướng "nối `budget_verdict`".**
  Nó **đã** được nối ở `request_recovery.rs:106` và `tool_step.rs:87`;
  `check_budget` không còn tồn tại. Dòng đó là tài liệu cũ.

---

## 6. Việc ngoài code

- `benchmark_runs/` nằm trong `.git/info/exclude` — adapter định nghĩa cấu hình
  benchmark không được version control. Đã ghi ở `agent-optimization-plan.md:110`.
- Key benchmark nằm trong log chat, cần revoke sau khi hết dùng
  (`agent-optimization-plan.md:109`).
- `docs/05-event-model.md:117,137-140` liệt kê `provider.request.failed` và
  `router.*` như event, nhưng chúng là log `tracing`, không có trong bảng
  `events`. Tài liệu lệch với code.

---

## 7. Ước lượng

| giai đoạn | công | rủi ro |
|---|---|---|
| G0 | 1–2 ngày | thấp — không đổi hành vi, chỉ thêm ghi. **Code xong; cổng nghiệm thu chưa chạy** (cần 1 trial live) |
| G1+G2+G3 | 3–4 ngày | **cao** — hai lỗi ở mục 3.2 triệt tiêu lẫn nhau; merge thiếu một nhánh sẽ hỏng cả benchmark. **Cả ba xong và đã nối; G3 mutation-verified; G2.4 xong nhưng còn số 45 s chưa đo** |
| G4 | 1 ngày | thấp — một dòng ở `dispatch.rs`. **Xong, mutation-verified, 205/205 xanh** |
| G5 | 2 ngày | trung bình — đường hoàn tất mới, nhưng dùng enum có sẵn |
| G6 | 0,5 ngày | thấp — hai thay đổi cấu hình, nhưng **tốn tiền API**: ~2× thời gian thực. **Cả hai đã có sẵn trong cây** |
| G7 | 0,5 ngày | thấp. **Đạt** — không tốn thêm công, code đã có sẵn |
| G8 | 1 ngày | thấp — phần lớn là đo bằng `curl` trên endpoint có sẵn. **G8.0–G8.2 + G8.3-a xong; cổng không đạt vì đối tượng đo không tồn tại** |

### 7.1 Số kiểm thử đã tự chạy, không tin báo cáo sub-agent

`AGENTS.md` yêu cầu mọi tuyên bố phải truy được về `file:line` đã thực sự mở đọc, và
nhắc rằng lần audit 2026-09-26 sáu tuyên bố sai vì tin tóm tắt sub-agent. Bốn crate
bị sửa trong đợt này đã được chạy lại bằng lệnh của tôi, không dùng con số sub-agent
đưa về:

| crate | lệnh | kết quả | ghi chú |
|---|---|---|---|
| `wind-agent` | `cargo test -p wind-agent --locked -- --test-threads=1` | **128 pass / 0 fail / 1 ignored** (exit 0) | **Không có feature `system-gates`** — `agent/wind-agent/Cargo.toml` không có mục `[features]`, nên `--features system-gates` exit 101 với `the package 'wind-agent' does not contain this feature`; feature đó thuộc `wind-runtime`. Con số **110** trước đây là baseline, nay **+18** = 6 unit test trong `execution_loop.rs` + 12 integration test trong `tests/deadline_probe.rs` (G5.1/G5.2). Test `#[ignore]` là `a_retry_decays_its_deadline_from_what_the_last_request_burned`, tốn 61 s provider thật; đã chạy thủ công một lần, xanh (`deadlines[1] == Some(60_000)`) |
| `wind-model` | `cargo test -p wind-model --locked -- --test-threads=1` | **205 pass / 0 fail** | |
| `wind-runtime` | `cargo test -p wind-runtime --locked --features system-gates -- --test-threads=1` | **264 pass / 2 fail** | 2 fail là `e2e_06_cancel_terminates_a_running_process` và `test_unity_hub_and_editor_discovery_probe`; A/B trên cây sạch cho thấy chúng đỏ sẵn, không phải hồi quy |
| `wind-router` | `cargo test -p wind-router --locked --no-fail-fast -- --test-threads=1` | **277 pass / 0 fail / 10 ignored** (30 target) | ⚠️ **con số 233/0/3 trước đây đã hết hạn** — một session khác (`router-live-fault-testing`) đang viết thêm 6 file test `router_*_faults.rs` vào **đúng crate này**. Chênh lệch `+44 pass / +7 ignored` = **51 test**, khớp đúng tổng `#[test]` của 6 file mới (18+8+7+2+9+7); 7 ignored là `router_live_provider_faults.rs`, tất cả `requires OPENROUTER_API_KEY and network`. **Không test nào trong số đó thuộc G2.4.** 3 ignore cũ vẫn nguyên: `p02_capture_stream.rs:57`, `p02_live_probes.rs:160`, `router_live_smoke.rs:194`. Vì crate còn đang bị session khác sửa, đây là ảnh chụp tại một thời điểm, không phải trạng thái ổn định |
| `wind-adapters` | `cargo test -p wind-adapters --locked --no-fail-fast -- --test-threads=1` | **244 pass / 3 fail / 1 ignored** | 3 fail: `every_acceptance_task_plans_with_authoritative_evidence` (`tests/p21_acceptance.rs:328`), `p14_cases_route_to_the_primary_capability` (`tests/planner_routing.rs:74`), `appcontainer_token_has_no_network_capability_sids` (`tests/windows_sandbox.rs:132`). **A/B sạch đã chứng minh đỏ sẵn**: dời `tests/failed_request_cost.rs` (file test G0.3 của tôi) ra `%TEMP%` rồi chạy lại → **242 pass / 3 fail / 1 ignored**, đúng ba tên trên; chênh lệch 244−242 = 2 pass chính là hai test của file mới |
| `wind-architecture-tests` | `cargo test -p wind-architecture-tests --locked -- --test-threads=1` | **4 pass / 1 fail** | ⚠️ **hồi quy do đợt này**, xem 7.2. Đây là gate chạy trong CI (`.github/workflows/ci.yml:165`, job `ci-architecture`) — tức là **CI đang đỏ**, không phải chuyện trang trí |

### 7.2 Hồi quy: gate ngân sách điều hướng vỡ vì đợt này

Đây là phát hiện tôi **không ngờ tới** và phải tự phát hiện, không phải ai báo: `AGENTS.md`
nói "có gate kiểm" cho `README.md`/`ARCHITECTURE.md`, nhưng gate thật không nằm ở
`scripts/` hay `ci.yml` mà là `tests/architecture/ai_navigation.rs`, và **tôi chưa từng
chạy nó**. Chạy thì đỏ.

`acceptance_cases_fit_navigation_budget` đòi bộ file mà một người sửa được trong
một lần ngồi: `MAX_CONTEXT_LOC = 2000` (`ai_navigation.rs:46`), cộng
`count_lines` trên mọi `navigation_files` (`:560-567`; `count_lines` =
`text.lines().count()`, `wind-architecture-tests/src/lib.rs:72-77`).

Hai case vượt, và **cả hai đều xanh ở HEAD**:

| case | ở HEAD | bây giờ | vượt | file đã lớn thêm |
|---|---|---|---|---|
| `agent-duplicate-tool-calls` | 1622 | 2146 | +146 | `execution_loop.rs` 953 → 1476 (**+523**) |
| `reasoning-stream-timeout` | 1953 | 2444 | +444 | `stream_invariants.rs` 680 → 969 (+289), `assembler.rs` 727 → 824 (+97), `attempt.rs` 432 → 537 (+105) |

Cách đối chiếu: tôi cộng `git show HEAD:<file> \| wc -l` cho đúng danh sách
`navigation_files` của từng case. Phương pháp này tự kiểm được: hai tổng "bây giờ"
nó tính ra **2146** và **2444**, đúng bằng hai số mà test in ra.

**Case 1 — đã sửa.** `execution_loop.rs` đã nuốt cả `probe_deadline` (G5.1). Đã tách
ra `src/execution/execution_loop/deadline_probe.rs` (module con, vì mọi field của
`CodingLoop` đều private — chỉ module con mới truy cập được). 1476 → **1106** dòng,
context còn **1776 < 2000**. Không đổi hành vi: `cargo test -p wind-agent` vẫn
**128 pass / 0 fail / 1 ignored**, clippy vẫn đúng 2 cảnh báo cũ.

**Case 2 — đã sửa (2026-09-28).** Ba lựa chọn, và **lựa chọn 2 tưởng không giúp
nhưng thực ra giúp**; lựa chọn 1 vẫn bị loại, lựa chọn 3 là phần lớn công việc:

1. ~~**Sửa danh sách `navigation_files`**~~ — **không làm, và sẽ không bao giờ
   làm.** Bỏ `tests/stream_invariants.rs` khỏi nav set (2444 − 969 = 1475, xanh)
   là sửa chính cái gate để nó xanh. Cả 9 case còn lại đều đưa README của capability
   vào `navigation_files` — đó là quy ước, bỏ ở một case là chơi xấu.
2. **Tách file test** — dời 4 test G2 ra `tests/first_token_gate.rs`. Tôi đã thử
   tính: khung fixture dùng chung (`InvariantPort`, `request`, `gateway`,
   `gateway_with_cap`, import) chiếm ~244 dòng, nên file mới ~460 và file cũ còn
   ~752 — tổng **1212 > 969**.
3. **Rút gọn `assembler.rs` + `attempt.rs`** (1361 dòng source) đủ 445 dòng.

> **Đính chính mục 2.** Phép cộng 1212 > 969 ở trên **đúng cho cách làm của tôi lúc
> đó, nhưng sai như một kết luận.** Nó giả định cả hai file test vẫn nằm trong nav
> set *và* 244 dòng fixture vẫn nằm trong một trong hai file đó — tức là fixture
> được tính lần thứ hai. Cách làm duy nhất chưa ai thử là **đưa fixture ra
> `tests/support/mod.rs`** — một module không phải test target, vì cargo chỉ coi
> `tests/*.rs` ở cấp đầu là target — rồi không đưa nó vào nav set. Lý do không đưa:
> nav set là "file cần đọc để hiểu **invariant reasoning-stream-timeout**", còn
> `support/mod.rs` không chứa một assert nào, không có logic timeout, và dùng
> chung cho mọi test gateway của crate. **Cả 12 test vẫn nằm trong nav set** — không
> có bằng chứng nào của case bị rút khỏi danh sách.

Đã thực thi:

- `assembler.rs` 824 → **526**: `#[cfg(test)] mod tests` (306 dòng) tách ra
  `src/streaming/assembler/tests.rs` bằng `#[path]`, vẫn là module con vì hai test
  assert field private `tools`/`tool_calls` — đẩy lên public surface chỉ để test
  là đánh đổi sai.
- `attempt.rs` 537 → **396**: `timeout_gate.rs` (47 dòng) và `worker_support.rs`
  (112 dòng) tách ra, từng cái một mốc; `attempt.rs` chỉ còn vòng đời một attempt.
- `tests/stream_invariants.rs` 969 → **596**: mọi fake provider và cả hai hàm dựng
  gateway (244 + 163 = 407 dòng) sang `tests/support/mod.rs`.

Kết quả đo: context của case 2444 → **1675 LOC** (trần 2000). Cổng `ai_navigation`
xanh **5/5**. `cargo test -p wind-model` **205/0**, clippy sạch, không cảnh báo.
Không đổi một dòng hành vi nào — cùng 12 test, cùng 12 tên, cùng kết quả.

Lưu ý thẳng thắn: `apps/cli/src/deps.rs` 692 → **701** dòng, chạm ngưỡng review band
700 của gate `file_size`. Đó là **cảnh báo, không phải lỗi**; nguyên nhân là khối
`Policy` mới viết đúng quy ước comment 2–3 dòng của mọi khối lân cận
(`deps.rs:479-481`, `:484-487`). Không bóp comment để lấy lại 1 dòng.

Năm crate này là toàn bộ bề mặt bị sửa. Ngoài ra `apps/cli` sửa một dòng
(`chat.rs:412` thêm `elapsed_ms` vào pattern `TurnOutcome::Failed` và vào JSON phát
ra). `wind-cli` là crate riêng, **không** phải dependency của `wind-runtime`, nên
năm lần chạy trên không bắt được lỗi pattern thiếu field ở đó — phải build riêng:

```text
cargo check -p wind-cli --locked        # Finished, 0 cảnh báo
```

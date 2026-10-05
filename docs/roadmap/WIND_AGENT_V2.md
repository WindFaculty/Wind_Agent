# WIND_AGENT_V2 — Lộ trình brownfield

> **Nguồn sự thật:** file Markdown này. File HTML là **sản phẩm sinh ra**
> (`python scripts/render-v2-roadmap.py`), không sửa tay. Sửa HTML mà không
> sửa file này thì thay đổi bị mất khi regenerate.
>
> **Snapshot lịch sử:** `fd43bc0` (2026-10-03); record P0 nhắc `8de9241`
> (2026-10-04), chưa reconcile với `BASELINE.json:5-12` trong review này.
> **Review roadmap:** 2026-10-04, worktree dirty; không chứng nhận lại P0.
> **Ground truth:** [`CURRENT_STATE.md`](CURRENT_STATE.md) ·
> [`BASELINE.json`](BASELINE.json) · [`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md)
> **Quyết định kiến trúc:** [`ADR-022`](../adr/ADR-022-roadmap-v2-back-into-tracking.md)

---

## North Star

> **Việc đầu tiên không phải xây Decision Engine. Việc đầu tiên là có
> benchmark baseline.**

Số đo lịch sử trong [`BASELINE.json`](BASELINE.json) ghi 305.036 dòng Rust,
38 workspace member và 20 capability; đây là snapshot có worktree dirty,
không phải phép đo lại trên checkout hiện tại (`BASELINE.json:5-29`). Hai lượt
đầy đủ ghi 2.452 + 317 = **2.769 pass**, 57 + 1 = **58 fail**, 17 + 1 =
**18 ignored** (`BASELINE.json`, `test_runs` nhãn `rust_remaining` và
`wind_adapters_full`; lệnh và phạm vi đo nằm trong từng record).

Đây là **software correctness test**, chưa trả lời coding agent giải được bao
nhiêu task. Artifact [`ps_run2.json`](../../evidence/bench_phase1/ps_run2.json)
ghi `agent.score=1.0`, 33/33 verdict nhưng cũng ghi
`is_model_measurement=false`, `score_kind=local_deterministic_pass_rate`.
Không dùng nó làm `Current WindAgent baseline = X` cho Phase 1.

Ba khoảng trống cần kiểm chứng là Decision Engine, **telemetry runtime bền vững
và wiring**, và **benchmark năng lực agent**. Không gọi cả tầng đo lường là
chưa tồn tại: loader, harness và profile tracker đã có (bảng review bên dưới).
Baseline agent hiện là **UNKNOWN / NOT_VERIFIED**; Phase 1 phải đo trước Phase 2.

Nhiều cơ chế fail-closed có implementation; việc có implementation hoặc wiring
không chứng nhận production. `policy/engine.rs:62-94` từ chối path ngoài scope
và mutation khi sandbox không khả dụng theo policy; `config/policy.toml:9-10`
bật hai hard deny. Đỏ vì deny là kết quả test cần phân loại, không tự động là
bug, cũng không tự động chứng minh toàn bộ đường production đúng.

---

## Nguyên tắc bất di bất dịch

1. **Không dựng lại cái đang chạy.** Chế độ mặc định là PRESERVE.
2. **Mọi tuyên bố phải có `file:line` đã mở đọc** — hoặc có số kèm phương pháp đo.
   Các đính chính lịch sử nằm ở `docs/audit/correction-log.md` và
   `BASELINE.json.known_correction`; không suy ra hiện trạng từ summary cũ.
3. **Fail-closed là hành vi đúng.** Đừng tắt cờ deny để test xanh.
4. **Không có số phần trăm "đúng".** Không mẫu số thì không có tỷ lệ.
5. **Benchmark trước, tối ưu sau.** Không tối ưu cái chưa đo.

---

## 1. Bản đồ hiện trạng: PRESERVE / EXTEND / NEW / RESTORE

Giữ 13 subsystem của roadmap; mặc định **PRESERVE**. Các biến thể hợp lệ:
`PRESERVE`, `PRESERVE_STRENGTHEN`, `PRESERVE_MEASURE`, `PRESERVE_BENCHMARK`,
`EVOLVE`, `EXTEND`, `FIX_BENCHMARK`, `NEW`, `RESTORE`, `REMOVE`.
`NEW` chỉ là experiment có điều kiện; không phải yêu cầu rewrite kiến trúc.

| # | Hệ thống | Quyết định | Cơ sở đã mở đọc / giới hạn |
|---|---|---|---|
| 1 | Persistence (SQLite) | **PRESERVE** | `connection.rs:45-75` bật và kiểm WAL + FK; giữ durability, không thay bằng JSONL. Số migration/bảng/index lịch sử theo `BASELINE.json:31-43`, không dùng làm số checkout hiện tại |
| 2 | Capability system | **PRESERVE** | `ARCHITECTURE.md:186-210,278-289`: manifest → catalog; chạy lại `python scripts/generate-capability-catalog.py --check`. Không thêm registry cạnh `CAPABILITY.toml` |
| 3 | Architecture gates | **PRESERVE** | `tests/architecture/crates/wind-architecture-tests/Cargo.toml:14-44` khai 8 target; không hạ gate để benchmark đẹp. Debt count cũ được kiểm lại ở bảng review |
| 4 | Policy / security | **PRESERVE** | `policy/engine.rs:62-94`, `config/policy.toml:6-23`; giữ hard deny và approval authority |
| 5 | Verification | **PRESERVE_STRENGTHEN** | `complete.rs:222-240` fail khi thiếu verifier/verification plan; chỉ mở rộng ladder nếu A/B có giá trị |
| 6 | Tool runtime | **PRESERVE_BENCHMARK** | `tools/pipeline/execution.rs:301-311,490-525` revalidate path/cancel và tạo effect receipt; tree cleanup acceptance hiện tại **NOT_VERIFIED** |
| 7 | Context/index | **PRESERVE_MEASURE** | `runtime_builder.rs:241-289` mở/reuse index, tạo planner, fallback khi không khả dụng. Con số 28 builtin tool **NOT_VERIFIED** từ đoạn này |
| 8 | Agent kernel loop | **EVOLVE** | Giữ completion path `complete.rs:180-250`; tối ưu sau baseline và A/B, không rewrite kernel |
| 9 | Model router | **EXTEND** | Giữ health breaker `services/router/wind-model/src/routing/health.rs:272-310`; profile EMA đã có `services/router/wind-model/src/routing/model_profile.rs:129-180,335-385`, production wiring và observed solved-quality chưa được chứng nhận |
| 10 | Delegation | **PRESERVE_BENCHMARK** | `delegation/runtime.rs:507-515` enforce child cap; join failure lịch sử theo `FAILURE_TAXONOMY.md:128-141`. **OWNER: USER**, chỉ inspect/benchmark/report/propose |
| 11 | Decision Engine | **NEW** | Search `DecisionEngine` / `decision_engine` trên Rust được ghi lại trong bảng review; chưa thấy implementation, chỉ đề xuất experiment bounded/advisory |
| 12 | Model runtime telemetry | **EXTEND** | `services/router/wind-model/src/routing/model_profile.rs:129-180,237-243,307-315`: EMA, sample count, store key model_id đã có; bổ sung raw facts, identity và runtime wiring thay vì viết lại |
| 13 | Benchmark harness | **EXTEND** | `evaluation/bench/run_bench.py:250-255` đã có loader; `wind-evaluation/src/tasks/mod.rs:20-50,139-181` đã có split/holdout guard. RESTORE chỉ áp cho artifact cũ nếu có evidence lịch sử, không cho toàn bộ subsystem hiện tại |

### Review claim hiện tại

Đường dẫn ngắn trong evidence được phân giải theo bảng subsystem hoặc link
nguồn. Review ngày 2026-10-04 trên worktree đang dirty; **không re-run test
workspace, không gọi số lịch sử là acceptance hiện tại**.

| Claim trong roadmap trước review | Kết luận | Source evidence / phương pháp |
|---|---|---|
| 37 crate nhưng ground truth 38/38 | INCOMPLETE | `BASELINE.json:23-29` ghi 38 member; giữ số lịch sử kèm phạm vi từng run, không gộp hai SHA thành một run workspace |
| 57/58 failure đều do môi trường trừ một code bug | FALSE | `FAILURE_TAXONOMY.md:51-72,128-141`: 48 environment + 7 WIP + 1 code + 1 unknown = 57; adapters thêm 1 failure, evidence nguyên nhân cần kiểm lại |
| Model telemetry chưa có, grep EMA bằng 0 | FALSE | `services/router/wind-model/src/routing/model_profile.rs:129-180,335-385` có EMA/sample count; chưa chứng nhận wiring/raw durability |
| Harness không có vì tên MicroBench/WindBench không xuất hiện | FALSE | `evaluation/bench/run_bench.py:250-255` và `wind-evaluation/src/tasks/mod.rs:20-50` có implementation; grep tên không chứng minh vắng capability |
| Digest chỉ ghi, không so; arm/cohort không tồn tại | FALSE | `run_bench.py:1844-1854` so digest; `:1785-1790` kiểm arm. Các claim vắng mặt cũ đã stale; không suy từ đây là toàn protocol đã TESTED |
| X = 1.0 đóng Phase 1 agent baseline | FALSE | `ps_run2.json` có `is_model_measurement=false`; chỉ là kết quả software correctness. Baseline agent **UNKNOWN** |
| Oracle coherence 100% chứng minh behavioral oracle | FALSE | `run_bench.py:610-617,2220-2223` tự khai scope document coherence, không execute Rust |
| Dataset split chưa tồn tại | INCOMPLETE | `evaluation/wind-evaluation/src/tasks/mod.rs:20-26,139-181` có Development/Regression/Holdout; mapping sang Python suite và enforcement end-to-end **NOT_VERIFIED** |
| 18 debt entry hiện tại | FALSE | Đếm array-table TOML của `architecture-debt.toml`: 5 file_size_debt + 12 wiring_debt = 17; đây là inventory, không chứng minh deadline machine-check |
| Decision Engine đã có | UNKNOWN về semantics; chưa thấy symbol | `rg -n -g '*.rs' 'DecisionEngine\|decision_engine' core runtime agent services features infrastructure apps integrations evaluation`: review chạy exit 1, 0 hit; tên khác vẫn cần P0.4 khảo sát |
| P0 DONE đồng nghĩa worktree hiện tại sạch / CI đã acceptance pass | FALSE / NOT_VERIFIED | `BASELINE.json:5-12` ghi dirty snapshot; P0.8/P0.9 chỉ giữ lịch sử proposal/record, cần log/SHA gate mới |

### 1.1 Bốn giả định sai của bản roadmap cũ

Giữ các quyết định chống rewrite của roadmap; không tái khẳng định số mục của artifact cũ chưa mở đọc:

| Bản cũ nói | Thực tế | Bằng chứng |
|---|---|---|
| "Không tái tạo 38 crate, bắt đầu 8–12 crate" | Cấu trúc hexagonal + `CAPABILITY.toml` **đang chạy và có gate**. Dựng cây mới = vứt hệ thống catalog đã hoàn thiện | `ARCHITECTURE.md:186-210`; catalog gate chạy lại trong validation |
| "JSONL trước, SQLite sau" | SQLite có writer bật và kiểm WAL/FK; số migration là snapshot lịch sử | `migrations/sqlite/`, [`connection.rs:51`](../../infrastructure/platform/wind-platform/src/database/connection.rs#L51) |
| `Blocked` là trạng thái sẵn có | [`state.rs`](../../agent/wind-agent/src/domain/state.rs) chỉ có 5: Created / Running / Completed / Cancelled / Failed. **`Blocked` không tồn tại** | Đọc trực tiếp enum |
| "Runtime integrity đã wired production" | Quá mạnh. Có implementation fail-closed; production wiring/acceptance phải kiểm riêng | `policy/engine.rs:62-94`; không có acceptance run hiện tại |

**Về `Blocked`:** nếu cần, thêm nó như **thay đổi đề xuất** qua enum riêng
`ExecutionDisposition` tách khỏi `TurnState`. Tách vì `TurnState` là trạng thái
vòng đời turn; "bị chặn chờ quyết định" là **quyết định thực thi**, không phải
trạng thái sống. Đây là **PROPOSAL**, không sửa enum trong task này;
`agent/wind-agent/src/domain/state.rs:17-35` là lifecycle/terminal contract cần giữ.

---

## 2. Thứ tự 8 phase

```
Phase 0  Ground Truth          ← software correctness, không đổi kiến trúc
Phase 1  Benchmark Foundation  ← baseline năng lực agent
Phase 2  Decision Engine       ← experiment advisory, tool routing, shadow
Phase 3  Model telemetry       ← raw facts + derived stats
Phase 4  AUTO Control Plane    ← shadow → opt-in → A/B → default có gate
Phase 5  Context & Agent Loop  ← preserve, đo và A/B
Phase 6  Delegation            ← OWNER: USER
Phase 7  Parity Protocol       ← harness / product / cost-normalized
```

Mỗi mục mang 6 trường: **STATUS · OWNER · EVIDENCE · CHANGE · METRIC · GATE**.
OWNER là capability chịu trách nhiệm theo catalog, không phải một người đã
nhận việc. Trừ **USER** ở Phase 6, các owner cần xác nhận khi triển khai.
Phase 1 baseline hợp lệ chặn Phase 2; Phase 3 có thể instrument song song nhưng
chỉ dùng telemetry cho routing khi đạt gate. Phase 4 cần cả P2/P3 và P1;
Phase 5 tối ưu cần P1. Phase 7 cần run protocol, không phụ thuộc owner hoàn
thành delegation để báo giới hạn trung thực.

---

### Phase 0 — Thiết lập ground truth

**Mục tiêu:** có số đo đúng trước khi viết dòng code đầu tiên của V2.
**Cấm:** mọi thay đổi kiến trúc ở phase này.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P0.1 Chốt SHA + worktree state | PARTIAL — historical record | roadmap owner | `BASELINE.json:5-12`; `CURRENT_STATE.md:3-5` có snapshot khác nhau | Reconcile SHA/phạm vi đo, ghi dirty paths; không dọn thay đổi của USER trong review này | số record thiếu identity hoặc mâu thuẫn | mọi output ghi SHA/worktree rõ, không claim sạch từ snapshot khác |
| P0.2 Đếm quy mô kèm phương pháp | PARTIAL — historical record | roadmap owner | `BASELINE.json:14-29`: 305.036 dòng lịch sử | Lặp loc_command đã ghi khi đo lại, phân biệt workspace members và nested capability | LOC/member/manifest count tái lập trên pinned tree | lưu method + SHA; số hiện tại không lấy từ snapshot cũ |
| P0.3 Đếm bảng/index | **IMPLEMENTED + GATED — sau một đính chính, xem `docs/audit/correction-log.md`** | persistence owner | `BASELINE.json` `persistence.domain_tables=38`, `.indexes=44`. Số 48 trước đây là số lệnh `CREATE`, không phải số tên; đã sửa. Gate: `scripts/check-schema-counts.py` — apply 14 migration vào SQLite thật rồi đọc `sqlite_master`, stdlib-only nên chạy được trên checkout sạch. **Đổi lớn so với bản ghi trước**: gate **đọc số kỳ vọng từ chính `BASELINE.json`** (`baseline_persistence()`), không còn giữ bản sao `EXPECTED_TABLES/EXPECTED_INDEXES` bằng hằng số. Bản cũ **chưa từng mở file đó** mà dòng thành công vẫn in "matches docs/roadmap/BASELINE.json" vô điều kiện — sửa doc thành số khác vẫn xanh. Mutation cũ chỉ đổi hằng số của chính gate, tức bỏ qua đúng hướng cần kiểm. Nay mutation-verified cả hướng doc: `indexes→48` ⇒ FAIL; `domain_tables→39` ⇒ FAIL; thêm 1 index hợp lệ ⇒ `got 45`; migration hỏng ⇒ FAIL nêu đích danh file | Parse CREATE TABLE/INDEX theo tên phân biệt; schema_versions ghi riêng | unique names vs raw statements = 38/44 vs 39/47 (48 nếu regex khớp comment `0011_delegation_writer.sql:12`) | danh sách tên + count tái lập bằng cách apply 14 migration vào SQLite thật rồi đọc `sqlite_master`; `IF NOT EXISTS` xuất hiện 0 lần nên không thể là nguyên nhân; **và doc phải khớp, không phải chỉ migration khớp** |
| P0.4 Xác nhận phần **không** có | PARTIAL | roadmap owner | Bảng review: telemetry/harness đã có; symbol search engine 0 hit chưa chứng minh semantics vắng | Khảo sát source và call path thay vì tin verified_absences cũ | mỗi absence có search scope/pattern + source investigation | false absence được sửa; chưa đủ evidence ghi UNKNOWN |
| P0.5 Chạy test workspace | PARTIAL — historical record | runtime + evaluation | `BASELINE.json:60-88`: 2.452/57/17, adapters excluded | Đo lại correctness khi chốt tree, all-features/no-fail-fast/test-threads=1; giữ system-gates coverage | target headers/results; pass/fail/ignored theo crate/feature | log + exit + SHA; không lấy fail-fast partial làm workspace total |
| P0.6 **Phân loại failure** | PARTIAL — historical record | evaluation; USER cho delegation | `FAILURE_TAXONOMY.md:51-72,128-141`; partition bên dưới | Tách primary environment/code/WIP/unknown và secondary tags | 57 primary labels lịch sử + 1 adapters cần xác nhận | primary sums to 58; unknown explicit; không cộng WIP hai lần |
| P0.7 Chạy nốt `wind-adapters` | PARTIAL — historical record | adapters + evaluation | `BASELINE.json:90-110`: 317 pass / 1 fail / 1 ignored, 35 target | Giữ full crate correctness test ở P0; kiểm log và cause trước xác nhận lại | 35 header/result pairs theo record, completeness hiện tại NOT_VERIFIED | full test log đúng SHA/feature; no-fail-fast/test-threads=1; không làm mẫu số agent benchmark |
| P0.8 Quyết định sandbox cho CI | PARTIAL — governance ghi lại | security + CI owner | `FAILURE_TAXONOMY.md:192-258` chọn tách job; CI run chưa chứng nhận | Giữ lựa chọn 2; đo runner capability khi triển khai, không tắt hard deny | sandbox capability, affected target/failure count trên run thực | quyết định ghi rõ; real CI artifact; không dùng fail-closed OFF cho xanh |
| P0.9 Dọn file sửa | PARTIAL — snapshot cần reconcile | USER + roadmap owner | `CURRENT_STATE.md:3-5` nói sạch; `BASELINE.json:5-12` nói dirty | Owner chốt tree/phạm vi đo; không revert WIP | unresolved/dirty paths và catalog drift | sạch hoặc phạm vi explicit; catalog và architecture gates chạy thật, không claim từ lịch sử |
| P0.10 Chốt ADR về roadmap | PARTIAL — ADR IMPLEMENTED | roadmap owner | [`ADR-022`](../adr/ADR-022-roadmap-v2-back-into-tracking.md) `:1-7,29-50,82-88` | Giữ tracked Markdown + generated HTML; owner reconcile wording output/OWNER khi cập nhật ADR | governance record phù hợp measurement outputs + sáu trường | ADR tồn tại/accepted; wording lịch sử không được diễn giải là cấm governance prerequisite |

**Canonical measurement outputs:** `CURRENT_STATE.md` · `BASELINE.json` ·
`FAILURE_TAXONOMY.md`.

**Governance prerequisite:** ADR về roadmap trở lại tracked documentation,
[`ADR-022`](../adr/ADR-022-roadmap-v2-back-into-tracking.md) đã có
(`:1-7,29-50`). ADR không tính là measurement output. ADR hiện còn wording
“ba output”/“5 trường”; cách áp dụng trong review này là ba **measurement**
output và thêm OWNER, không tạo nguồn sự thật thứ hai. Sửa ADR thuộc owner,
không thực hiện trong review này.

Các nhãn DONE cũ được hạ thành PARTIAL: đây là record lịch sử, không có
re-run gate hiện tại trong task sửa tài liệu. P0.7 vẫn ở Phase 0 hoàn toàn;
chạy `cargo test -p wind-adapters --locked --all-features --no-fail-fast -- --test-threads=1`
là software correctness, không phải agent capability benchmark.

**Failure taxonomy — primary partition:**

| Phạm vi | Environment | Code | WIP | UNKNOWN / NOT_CONFIRMED | Total |
|---|---|---|---|---|---|
| rust_remaining lịch sử | 48 | 1 | 7 | 1 | 57 |
| wind_adapters_full lịch sử | 0 confirmed trong review | 0 confirmed | 0 | 1 cần xác nhận lại nguyên nhân | 1 |
| Hai run gộp có ghi phạm vi | 48 | 1 | 7 | 2 | 58 |

Phương pháp: cộng S1/S2/S3/S6 = 25+18+3+2 = 48 theo
`FAILURE_TAXONOMY.md:51-72`; S4=7, S5=1, S7=1. Adapters có 1 failure theo
`BASELINE.json.test_runs[wind_adapters_full]`; nhãn S6 ở record cũ chưa được
review này xác nhận từ log, nên để UNKNOWN. WIP là primary classification,
không đồng thời cộng vào code/environment. **Primary classification sums to
total failures. Secondary tags may overlap.** `FAILURE_TAXONOMY.md:270`
vẫn nói 56/57 environment: stale, không dùng làm kết luận.


**Exit gate (chưa chứng nhận lại):** từng row có evidence đúng SHA/phạm vi, mọi
primary failure được phân loại hoặc explicit UNKNOWN · `wind-adapters` có số chạy trọn · quyết định sandbox được ghi ·
worktree sạch hoặc ghi rõ phạm vi đo · `BASELINE.json` tái sinh được từ cùng
lệnh.

---

### Phase 1 — Benchmark Foundation

**Mục tiêu:** `Current WindAgent baseline = X` trên task năng lực agent thực,
trước Decision Engine. Giữ harness/evaluator hiện hữu, không sửa hành vi agent
để làm baseline đẹp. Không còn task chạy `wind-adapters` trong Phase 1.

Review đếm bằng `Path('evaluation/tasks').glob('*/task.toml')` và
`glob('*/oracle.json')`: **33 task manifest + 33 oracle**. Loader đã có ở
`evaluation/bench/run_bench.py:250-263`. Số lượng fixture không chứng minh đây là 33 coding task
đại diện. Phải khảo sát task mix, grading và runtime path trước khi đo X.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P1.1 Loader và harness composition | PARTIAL — IMPLEMENTED loader | evaluation | `evaluation/bench/run_bench.py:250-284`; `evaluation/wind-evaluation/src/tasks/mod.rs:20-50` | EXTEND task_loader, workspace_provisioner, agent_runner, oracle_runner, scorer, reporter theo port/convention hiện có | load coverage; workspace isolation; runner exit classification | task malformed/empty fail-closed; lỗi provision/runner không phát agent score; contract run thực |
| P1.2 Dataset có điểm số và split | **PARTIAL — SPLIT GATED, grading còn nợ** | evaluation | Split vocabulary lấy từ Rust (`evaluation/wind-evaluation/src/tasks/mod.rs:20-27`), loader từ chối split không có trong từ vựng / trùng `task_id` / split rỗng. Guard `check_split_contract.py` 26 check EXIT=0. Cây thật: **DEVELOPMENT=16, REGRESSION=10, HOLDOUT=7** (quy tắc `sha256(task_id)[:8] % 100` → 60/85/100, chỉ đọc `task_id`, không đọc kết quả). **Drift gate đã bịa lỗ hổng và đã vá**: mọi check trước đó chạy trên bản sao mà chính guard ghi đè bằng `FIXTURE_SPLITS` (`26/4/3` — số của guard, không phải của repo), nên sửa `router` REGRESSION→HOLDOUT vẫn 4 guard xanh. Nay có `check_committed_tree_matches_the_rule()` :659, gọi từ `check_split_contract.py:778`; mutation-verified 2 chiều | EXTEND behavioral grading phía host; task mix đại diện | task IDs/digest mỗi split; contamination checks; raw solved/VALID count | split được pin trước run; agent không đọc hidden answers; holdout không dùng tuning; grading không |do model tự chấm |
| P1.3 Behavioral oracle | **PARTIAL — admission WIRED; behavioral oracle vẫn 0 implementation** | evaluation | **Đã đo 2026-10-05.** Oracle coherence: `run_bench.py:660-670` tự khai scope là *document coherence*, và `:2339` in lại nguyên văn vào artifact (*"this does NOT execute the Rust and is not a behavioural pass rate"*) — bằng chứng code tự thừa nhận, không phải lập luận của reviewer. Chạy thật, offline, `--no-arm`: **255/255 gate + 50/50 advisory, 33/33 coherent**, artifact `evidence/p13/oracle_selftest.json`. **Admission đã WIRED** (trước đây tồn tại mà không ai gọi): `run_bench.py:66` import, `:2238` `admission.admit()` chạy **trước** khi load, `:2259` NO_VALID_TASKS, `:2273` split rule áp cho **dân số đã admit** chứ không phải discovered; hai exit mới ở `:83-84` (HARNESS_FAILURE=6, NO_VALID_TASKS=7) vì 3 đã là EXIT_ORACLE_REGRESSION — consumer không phân biệt được "corpus hỏng hết" với "oracle hồi quy". Guard `check_admission_contract.py --require-integrated`: **0 failed, 0 pending**, 2 assertion end-to-end bật (broken tree → canary 32x + `INVALID_TASK` trong stdout; all-corrupt → exit 7, trước khi nối là exit 2, không phân biệt được với máy hỏng); CI `ci.yml:338-352` nay dùng cờ đó. **Còn nợ: `oracle_runner` — grep toàn repo 0 hit.** Coherence xanh **không** thay behavioral oracle | EXTEND oracle_runner độc lập model | oracle pass/VALID; số excluded theo từng trạng thái | Oracle = 100% trên tập VALID trước gọi agent; coherence xanh không thay behavioral oracle; external failure không là model failure |
| P1.4 Coding-agent runtime runner | **INSTRUMENT IMPLEMENTED + PROVEN; provider path BLOCKED** | runtime + evaluation | `runner/runtime_runner.py`: `provider_measured_a_model()` :705, `_negated()` :625, `grade()` :641, emit cờ tại :881; `NON_MEASUREMENT_EXIT = 3` :96. Guard `check_runtime_runner.py` 65 check EXIT=0, đánh binary thật; các check mới ở :401 (ghim literal 3), :580 (phủ định), :589 (token), :809 (lý do). **Ba lỗi đã sửa sau phản biện đối kháng, đều mutation-verified**: (a) `is_model_measurement` từng hằng cứng `True` — SAI, vì `config/providers.toml` ship `provider="scripted"`; (b) `grade()` khớp chuỗi trần chấp nhận **phủ định**; (c) guard exit-code tự đọc hằng từ module đang kiểm thử (tautology). `score_kind` = `runtime_path_pass_rate`, **không** phải model measurement | EXTEND: provider thật + trace execution → verification | actual model_request_count; coverage; solved/VALID; tool/cost/latency traces | chứng minh runtime path thực, không | chỉ runner gọi model trực tiếp; không score khi không/thiếu verdict; lỗi harness được tách |
| P1.5 Chốt baseline agent X | BLOCKED — harness READY, số chưa đo | evaluation | `BASELINE.json.benchmark_phase1.is_model_measurement=false` | Đo X, pin version/config/arm; lưu riêng baseline agent trong convention baselines/reports, không đổi ý nghĩa số correctness lịch sử | solved count/rate, cost/task, cost/solved, latency, run variance, uncertainty | valid task coverage đầy đủ, oracle đạt, actual requests >0, repeat protocol; gate thật chạy; không dùng X=1.0 từ adapters |
| P1.6 CI benchmark tiers | PROPOSAL | evaluation + CI owner | `.github/workflows/ci.yml:251` có advisory continue-on-error; CI acceptance run NOT_VERIFIED | EXTEND PR smoke 5–10 nhanh, nightly 30–100 có thể nhiều model, release/parity full VALIDATION + HOLDOUT + comparison | task count, runtime, budget mỗi tier; regression/error rate | smoke kiểm harness/catastrophic regression; không full benchmark mỗi PR; CI run artifact chứng minh tier/gate thực thi |

Structure mong muốn, **PROPOSAL**, ưu tiên folder hiện hữu (`evaluation/bench`
và `evaluation/wind-evaluation`), không tạo harness cạnh tranh:

```text
evaluation/
├─ tasks/
├─ bench/                     # harness hiện hữu; extend thay vì thay thế
│  ├─ task_loader
│  ├─ workspace_provisioner
│  ├─ agent_runner
│  ├─ oracle_runner
│  ├─ scorer
│  └─ reporter
├─ wind-evaluation/           # split / holdout / grading contracts hiện hữu
├─ datasets/                 # dataset metadata/version/split
├─ baselines/
└─ reports/
```

### P1.5 — trạng thái 2026-10-05

**Số chưa được đo.** Dưới đây là những gì đã sẵn sàng và những gì còn chặn.

Đã làm:

- `evaluation/bench/runner/runtime_runner.py:338` — `provision()` nhận
  `live_provider_config`. Không truyền thì hành vi **y hệt trước**: copy
  `config/` rồi `set_scenario()`. Truyền một đường dẫn thì file đó thay thế
  `providers.toml` đã copy. Mặc định vẫn là scripted — đó là thứ các guard
  offline chạy, và thay bằng một endpoint trả phí vào giữa chúng sẽ đặt lệnh
  gọi mạng vào một guard tự mô tả là không có lệnh gọi mạng nào.
- Bật/tắt qua `WIND_BENCH_PROVIDER_CONFIG`. Cơ chế là **đường dẫn**, không phải
  secret: config vẫn mang `credential_ref = "env://KIRAAI_API_KEY"`, và runner
  không bao giờ đọc, copy hay log giá trị.
- `services/router/wind-model/.../builtin.rs` — thêm record
  `kira/mimo-v2.6-flash-sale`. Bắt buộc: `gateway.rs:217` resolve model trong
  static catalog **trước** khi dispatch, nên model chưa có trong catalog thì
  `UnknownModel`.
- `config/providers.kira-mimo.toml` — profile live, chỉ mang tham chiếu
  `env://`, không có giá trị.
- `evaluation/bench/build_task_subset.py` — dựng `--tasks-dir` 30 fixture, bằng
  **chính `runtime_runner.asked_for()`** để suy ra, không hard-code danh sách.
  Loại `evolution` / `unity` / `unreal`: chúng không khai `[scenarios].expected`,
  nên `runtime_runner.py:890` từ chối — *đúng và sai không phân biệt được*.
  Không có subset này thì `run_bench.py:1673-1686` đặt `score = None` cho cả
  30 task còn lại. Manifest là biên nhận, đã commit.
- `evaluation/bench/run_p15_baseline.py` — repeat protocol, raw
  numerator/denominator, Wilson 95%, spread giữa các run, task đỏ, identity pin.
  Đã chạy `--dry-run`: preflight xanh, không có lệnh gọi provider nào.
- Guard: `check_runtime_runner.py` mới có 7 assertion cho công tắc live, và
  **xoá `WIND_BENCH_PROVIDER_CONFIG` ở cả hai đường** — không thì chạy guard
  trên máy đang đo baseline trả phí sẽ cài config live vào đúng các workspace
  mà guard dùng để chứng minh provider là `scripted`.

Còn chặn:

- **Lệnh gọi provider chưa được phép chạy.** Classifier chặn cả hai lần với lý
  do *Data Exfiltration* — `KIRAAI_API_KEY` sẽ tới `kiraai.vn`. Tôi không tự
  thêm được permission rule (`Bash(KIRAAI_API_KEY=*)` bị coi là auto-mode
  bypass); cần thêm ngoài auto mode rồi chạy:
  ```text
  python evaluation/bench/run_p15_baseline.py --repeats 3 --dry-run   # xanh
  python evaluation/bench/run_p15_baseline.py --repeats 3             # đo thật
  ```
- **Coverage là 30/33, không phải 33/33.** Cột "valid task coverage đầy đủ"
  của hàng này **chưa** được đáp ứng; số phải được báo kèm mẫu số và tên ba
  fixture bị loại.
- **Hai số, hai nhãn.** `runtime` (wind.exe dẫn model) và `agent` (vòng lặp tool
  Python) trả lời hai câu hỏi khác nhau. Chúng nằm ở hai file riêng và không
  bao giờ được gộp — xem `evaluation/baselines/README.md`.
- **Mọi số sẽ ra là `PRELIMINARY`.** Roadmap tự nói (`:428-435`) N ≥ 30 là
  coverage floor, không phải statistical power. Số phải kèm khoảng tin và
  không được so sánh với model khác trên margin mà hai khoảng tin chồng nhau.

**DEV** cho phép xem failure chi tiết để phát triển; **VALIDATION** chạy định
kỳ kiểm regression; **HOLDOUT** chỉ release evaluation, parity campaign và
kiểm overfitting, không tuning. Map DEV → Development, VALIDATION → Regression,
HOLDOUT → Holdout (`evaluation/wind-evaluation/src/tasks/mod.rs:20-26`), không đổi enum chỉ để đổi tên.
External benchmark, nếu dùng, là independent evaluation layer riêng.

**Oracle semantics:** admission ghi trạng thái trước đo. INVALID_TASK (task/
oracle sai), BLOCKED_EXTERNAL (dependency/provider/environment ngoài agent),
HARNESS_FAILURE (provision/runner/scorer hỏng) không vào mẫu số solved/VALID;
báo raw count và lý do loại để tránh survivorship bias. VALID task mà agent
làm sai vẫn là failure. Lỗi external phát sinh sau admission phải được ghi lại,
không lặng lẽ đổi mẫu số sau khi nhìn kết quả. Canary oracle hỏng phải chặn agent
start; oracle sạch phải cho phép start. Đây là gate **cần chạy**, không claim đã
acceptance pass từ một manual run cũ.

**Luật chống gian lận:** host giữ oracle; workspace agent không chứa hidden
answers; runner thay thế vẫn phải đáp ứng isolation contract. Ghi dataset SHA,
task IDs, arm/cohort, harness/oracle/runtime/provider versions; từ chối so khi
digest khác hoặc thiếu identity. `provider_calls_made` trong harness hiện đếm
usable verdict (`run_bench.py:1596-1599`), không được dùng như actual model
requests. Giữ coverage guard phát `None` khi thiếu verdict; 0 thật chỉ có nghĩa
khi có mẫu số hợp lệ. Không dùng coherence noise floor làm uncertainty solved rate.

**Sổ sửa sai lệch:** giữ các đính chính “6 task” → 33, “không loader” → có loader,
“model_requests” → trường verdict counter. Bỏ claim stale “digest không so” và
“không arm”: source hiện đã so digest và kiểm arm (bảng review). Không hồi sinh
claim chỉ từ grep tên framework hoặc artifact test có score đẹp.

**Exit gate duy nhất:** P1.1–P1.6 có run evidence tương ứng; oracle behavioral
100% trên VALID; baseline agent X với đủ identity, raw count và uncertainty;
CI tier liên quan có artifact thực. **Phase 1 hiện chưa đóng.**

---

### Phase 2 — Decision Engine

Chỉ bắt đầu experiment sau baseline agent hợp lệ P1. **NEW / EXPERIMENTAL**;
chỉ thành proposed EXTENSION khi benchmark chứng minh giá trị. Engine recommend,
deterministic policy là authority cuối. Model selection chỉ tích hợp sau P3.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P2.1 Schema quyết định bounded/typed | TODO | agent + runtime | `agent/wind-agent/src/domain/state.rs:17-35`; absence review ở trên | NEW recommendation: workflow, task class, complexity, reasoning/agent effort, tool family, candidate capabilities, tool_needed, context strategy, risk, parallelism recommendation, confidence, evidence refs | schema coverage; abstention; calibration | enum/bounds/version hợp lệ; invalid/low confidence fallback; không mutate TurnState |
| P2.2 Nguồn tín hiệu | TODO | agent | `runtime_builder.rs:241-289` index/planner hiện hữu | Đọc observe/infer/act và context evidence, không tự tạo facts | evidence coverage; disagreement; decision latency/cost | mỗi recommendation có evidence refs hoặc abstain; không bypass authority |
| P2.3 Capability catalog | **PARTIAL — metric có + gate mới; single source of truth VẪN CÒN NHIỀU registry thứ hai** | runtime | **Đo lại 2026-10-05, tự chạy lại bằng mắt.** Metric `unknown capability count` **nay đã tồn tại**: `scripts/check-capability-coverage.py` — **37** workspace member, **20** manifest (33 crate ref), **33/37** covered, **unknown = 4** (cả 4 đã có lý do ở `docs/13-dependency-model.md:37-45`); nested capability **7** crate, và đếm phẳng ra **26/33** — hai số đó là cùng một cây, nên gate in cả hai để số ngắn không phải khám phá lại mỗi lần audit. 4 exempt nằm trong `docs/architecture/capability-coverage-baseline.json`, gate là **ratchet**: hỏng khi bất kỳ khác biệt nào so với baseline. Cả hai chiều đã thử trên fixture dựng từ `Cargo.toml` thật + 20 manifest thật: cây sạch exit 0, **8/8 vi phạm đều đỏ**. Câu test **chứng minh gate không rỗng**: đột biến làm gate dễ tính (`and False`) thì cây sạch vẫn xanh nhưng 2 test chiều đỏ ngay. `python/tests/test_capability_coverage_gate.py` **16 pass**. Không cần cây đã build, không mạng. Wired vào `ci.yml` (job `ci-catalog`) và `scripts/test.ps1` — guard không wire thì không tồn tại. **Phần "một source of truth" thì VẪN ĐỎ, và đây là phát hiện quan trọng nhất:** `capability_area()` (`wind-adapters/src/intelligence/architecture.rs:23-38`) suy capability từ **đường dẫn**, đọc file Rust và đối chiếu: **chỉ 3/37 khớp, 27 phân kỳ, 4 undeclared, và 17 trên 20 manifest id không bao giờ được sinh ra**. Hai va chạm cụ thể — `features/coding` là của cả `intelligence` và `features`; `apps` là của cả `desktop`, `host`, `supervisor`. Nên "unknown capability count" hiện có **hai định nghĩa không tương thích** (membership = 4, runtime area = 27 phân kỳ); cái nào là ý P2.3 là **quyết định thiết kế, không phải chi tiết cài đặt**. Vì vậy phần EXTEND còn nợ, và **cố ý dừng lại** | EXTEND: thống nhất một từ vựng capability, runtime đọc catalog thay vì suy từ path | unknown capability count; catalog drift; **vocabulary divergence count** | một source of truth; catalog --check xanh; capability candidate không tự cấp permission |
| P2.4 Ghi decision evidence | TODO | agent + persistence owner | `connection.rs:45-75` SQLite writer | EXTEND durable decision record trong SQLite qua owner port/migration review; decision_runs là tên PROPOSAL | event coverage; persistence failures; replay identity | giữ schema/durability cũ; migration/recovery gate chạy; không storage JSONL thay SQLite |
| P2.5 A/B engine OFF vs ON | TODO | evaluation | P1 baseline agent chưa đo | Paired runs cùng task/config, chỉ khác arm engine | quality, cost, latency, tool errors, retries, repair loops | Pareto gate ở dưới; uncertainty không đủ → INCONCLUSIVE, giữ disabled |
| P2.6 Decision Engine — Tool Routing | TODO | agent + execution | `tools/pipeline/execution.rs:301-311,490-525` authority/receipt path | Recommend tool_needed, tool_family, candidate_capabilities, confidence; reasoning model/executor tạo exact arguments | wrong_tool_rate; denied_tool_rate; invalid_tool_arg_rate; redundant_tool_call_rate; tool_calls_per_task; tool_calls_per_solved_task; recovery_after_wrong_tool; unnecessary_mutation_attempt_rate | OFF/ON benchmark, mọi denominator định nghĩa trong config; giảm lỗi không bằng cách bỏ policy/verification |
| P2.7 Shadow rollout | TODO | runtime + evaluation | Proposed extension, chưa có acceptance evidence | SHADOW → OPT-IN → A/B → DEFAULT; log current_decision, decision_engine_recommendation, confidence, agreement | calibration, disagreement, unsafe recommendation rate, overhead | shadow không điều khiển action; shadow evaluation pass trước opt-in; từng promotion có evidence và rollback về OFF |

**Không được:** generate patch/shell command, generate exact tool arguments,
bypass policy/verification, quyết định permission/destructive approval, mutate
`TurnState` trực tiếp. `ExecutionDisposition` riêng chỉ là proposal; giữ lifecycle.

**Multi-objective/Pareto gate:** config trước run khai `min_valid_tasks`, run count,
confidence method/level, meaningful quality difference, non_inferiority_margin,
cost budget, meaningful cost reduction, latency/tool-error/retry/repair guardrails
và complexity/maintenance budget. Owner chọn threshold dựa baseline, variance
và product budget, không chọn sau khi nhìn kết quả. Không coi N ≥ 30 đủ bảo đảm
thống kê. Hai đường pass:

- Quality-improvement: quality tốt hơn baseline với chênh lệch có ý nghĩa theo
  interval/test đã đăng ký, cost trong budget, các guardrail đạt.
- Efficiency/non-inferiority: lower bound của Δquality ≥ -non_inferiority_margin,
  cost giảm đáng kể theo config và guardrail đạt. Tool error/latency có thể là
  trục lợi ích bổ sung nếu đăng ký trước; không thay nghĩa pass hậu nghiệm.

**Exit gate:** report OFF/ON có raw counts, uncertainty, overhead, invariants và
shadow evaluation; không pass hoặc INCONCLUSIVE → giữ engine OFF, ghi lý do.

---

### Phase 3 — Model profile + runtime telemetry

**EXTEND** tracker hiện có, giữ health breaker. Instrumentation có thể song
song P2, nhưng chưa được dùng điều khiển routing khi identity/raw facts chưa đạt.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P3.1 Raw model_request_event | **PARTIAL — port + bảng + retention gate + wiring thật đã đo trên lượt thật; đã commit `a34f6cd`; read path P3.3 xong** | router + persistence owner | **Tiền đề roadmap SAI — đo lại 2026-10-05, đã sửa.** Hàng này ghi `raw event store vẫn 0`. Ở cấp hệ thống, **SAI**: `migrations/sqlite/0003_model_gateway.sql:6-30` định nghĩa `model_requests`, `:38-51` định nghĩa `model_usage`, và `infrastructure/adapters/wind-adapters/src/agent/repository.rs:253` ghi chúng **từ code production**, đi tới qua `agent/wind-agent/src/execution/execute_turn.rs:191` → `model_step.rs:130,161` → port `agent/wind-agent/src/ports/turn_repository/port.rs:108` → impl `infrastructure/adapters/wind-adapters/src/agent/repository.rs:206`. Cái thật sự bằng **0** là raw fact **của router**, và lý do là kiến trúc chứ không phải bỏ sót: `wind-model` không có rusqlite, không có wind-adapters, nên **không thể** persist. **Đã làm:** port `ModelAttemptSink` (`services/router/wind-model/src/application/profile_instrumentation.rs:155`) + `ModelAttemptSinkError` (`:132`) + `NoAttemptSink` (`:170`), instrumentation nhận sink (`:246`), đếm `persist_failures` (`:257`), durable **trước** volatile (`:343`). Hiện thực SQLite: `infrastructure/adapters/wind-adapters/src/persistence/model/attempt.rs:314` (`SqliteModelAttemptSink`), insert `infrastructure/adapters/wind-adapters/src/persistence/model/attempt.rs:90`, purge `:138`. Migration `migrations/sqlite/0015_model_request_attempts.sql`, đăng ký version 15 (`infrastructure/platform/wind-platform/src/database/migration.rs:94`). Retention gate: `ModelAttemptRetention` (`infrastructure/adapters/wind-adapters/src/persistence/model/attempt.rs:380`), `purge_expired_attempts` (`:409`), runner nền `infrastructure/adapters/wind-adapters/src/persistence/model/attempt_retention.rs:30`. Config `storage.model_attempt_retention_ms` (`infrastructure/platform/wind-platform/src/configuration/model.rs:71`), mặc định 14 ngày, `0` = tắt gate. **Router mode KHÔNG ghi** (`runtime/wind-runtime/src/composition/providers.rs:533`) — cùng governance rule mà health store tuân thủ (`:488-493`): in-process gateway khi đó chỉ là diagnostics, ghi vào shared store sẽ đặt lịch sử model call cạnh tranh với `model_requests` của agent layer mà không có gì trong data nói cái nào đã trả lời user. **Test evidence: 16/16 xanh** (`infrastructure/adapters/wind-adapters/tests/model_attempt_store.rs`). **Mutation tự kiểm: 2 lần.** (a) lệch ngưỡng +60s → 2 test đỏ; (b) `OR 1=1` vào DELETE → `the_retention_gate_purges_only_expired_rows` đỏ. Khôi phục 16/16 xanh. Mutation (a) lọt lần đầu vì tuổi row cách ngưỡng nhiều ngày — đã thêm `the_threshold_is_exact_to_the_millisecond` để đóng lỗ hổng, rồi mutation bị bắt. **Wiring thật — đo 2026-10-05, đóng nợ "chưa đo observed vs persisted trên run thật".** Trước đó sink **chưa từng chạy ngoài test**: mọi test ở `model_attempt_store.rs` tự dựng sink và tự gọi `persist()`, nên gỡ hẳn wiring production vẫn xanh — đúng bài học P3.2 đã viết trong module doc. Nay có `runtime/wind-runtime/tests/p3_1_attempt_persistence_runtime_wiring.rs` (**4/4 xanh**): mở `WindRuntime` thật trên `scripted/main` offline, chạy một lượt coding thật qua `AgentFacade::coding_task`, **drop runtime**, rồi mở SQLite bằng connection thứ hai và đọc `model_request_attempts`. Đọc **sau** drop là cố ý: row còn thấy qua handle sống chỉ chứng minh có ghi vào DB đang mở; row đọc được từ connection thứ hai mới chứng minh nó đã **commit**, và đó mới là claim của gate bền. Ba khẳng định: (1) `stored == attempts` — **một row bền cho mỗi attempt đã quan sát**, lấy witness từ event tail in-RAM; (2) **runtime chưa dùng thì không gì cả** — migration có thể tạo bảng, nhưng không ai được đặt row vào, nên phép bằng ở (1) mới nói về lượt đó chứ không phải về lúc khởi tạo; (3) **attempt thất bại cũng bền, và retry thay nó cũng bền** — `migration 0015` tự biện minh bằng đúng trường hợp này (`:8-11`: một attempt gateway làm rồi bỏ là việc thật với provider thật và không xuất hiện ở bảng nào khác), mà một test chỉ đi đường thành công **không bao giờ** sinh ra row đó. **Mutation tự kiểm: 3 lần, 1 sống sót.** (a) gỡ `.with_sink(...)` khỏi `runtime/wind-runtime/src/composition/providers.rs:539` → 2/4 đỏ, `left: 0, right: 3` — đúng cái mutation mà test này sinh ra để săn. (b) bỏ row có `request_attempt > 1` → **SỐNG SÓT ở lần đầu**, cùng bài học fixture đặt xa biên lần này: `g04-fix-bug` tiêu một logical request cho mỗi model call (`infrastructure/adapters/wind-adapters/src/providers/scripted_scenarios.rs:333-348`), mọi attempt đều `request_attempt == 1`, nên nhánh `> 1` **không bao giờ chạy** — bằng chứng bằng `touch` rồi rebuild thật (`Compiling wind-adapters` trong log), không phải cache. Đã thêm builtin scenario **`g04-fix-bug-retry`** (`infrastructure/adapters/wind-adapters/src/providers/scripted_scenarios.rs`): attempt vật lý đầu reset connection, retry **cùng logical request đó** thành công, nên counter của `services/router/wind-model/src/application/dispatch.rs:60` lên tới 2. Chọn `ConnectionReset` chứ không phải `RateLimit` vì `services/router/wind-model/src/application/dispatch.rs:444-449` coi `HealthEvent::RateLimited` là `route_cooling` và **từ chối** retry cùng route. Chạy lại mutation (b) → đỏ. (c) bỏ row có `outcome = Failure` → **đúng 1 test đỏ** (`a_failed_attempt_and_its_retry_are_both_durable`), 3 test kia vẫn xanh vì đường thành công không có failure — tức bộ test phân biệt được, không chỉ đếm "có row hay không". **Còn nợ:** `COUNT` cho storage-overhead có API nhưng chưa nối vào metrics; `persist_failures` (`profile_instrumentation.rs:257`) **không có accessor ở facade** (`runtime/wind-runtime/src/facade/models.rs` không phơi nó cũng không phơi `has_durable_sink`), nên loss counter hiện không quan sát được từ ngoài — phép bằng `stored == attempts` ở trên là cách đọc **từ ngoài** của cùng một sự thật, chứ không phải bản thay thế cho một counter đã nối. **Read path cho P3.3 đã xong** (xem hàng P3.3) | **Port `ModelAttemptSink` ở wind-model, hiện thực SQLite ở wind-adapters** (hexagonal: wind-model không thể depend rusqlite). Bảng mới `model_request_attempts` vì `model_requests` là **agent-visible request**, còn đây là **physical attempt của router** — một candidate bị access policy skip, một route spawn hỏng, không có mặt ở `model_requests`; và `route_attempt` là per-ROUTE (`services/router/wind-model/src/application/dispatch.rs:233`) nên fallback chain đi 1→1. PK = (request_id, request_attempt) vì `request_attempt` là counter monotonic per-request (`services/router/wind-model/src/application/dispatch.rs:258`). Gateway không biết session_id/turn_id — bịa ra thì sẽ join vào session thật vĩnh viễn. Retention theo tuổi, chạy nền, không chạy inline với dispatch (delete là BEGIN IMMEDIATE trên cùng writer) | `persist_failures` (đếm loss, expose qua instrumentation); `purged()` trên runner; `ModelRequestAttemptRepository::count`; observed vs persisted requests (chưa đo); storage overhead (chưa đo) | **không mất request lặng lẽ**: sink trả `Err` → `persist_failures` tăng, KHÔNG làm fail model call (test `a_refused_sink_is_counted_rather_than_swallowed`); **missing là UNKNOWN**: usage NULL chứ không 0 (test `missing_usage_is_null_and_not_zero`). **không bypass SQLite**: đi qua `Storage::commit` của writer thread, không connection thứ hai — vì G02-01 nói mọi mutation của một storage root đi qua một writer, và replay order phải tất định. **privacy/retention gate chạy**: có runner nền + config, test `the_retention_gate_purges_only_expired_rows`, `the_threshold_is_exact_to_the_millisecond`, `a_zero_window_disables_the_gate_without_deleting`, `a_disabled_gate_holds_no_thread`, `an_enabled_gate_starts_and_stops` |
| P3.2 Instrument mọi model request | **PARTIAL — wiring + test evidence CÓ; cost/version chưa vào** | router + runtime | **Đo lại 2026-10-05, tự chạy lại, không tin tóm tắt.** Cả hai arm wire trong `ModelGatewayService::dispatch_candidates`: success `services/router/wind-model/src/application/dispatch.rs:288-306`, failure `:326-345`. Latency đo bằng `attempt_started.elapsed()` chứ không đọc từ response (`:257`, `:299`) để success và failure nuôi **cùng một chiếc đồng hồ** vào cùng một EMA. Emission đọc từ response đã giao (`:287`) vì đó là nơi duy nhất có câu trả lời. **Test evidence: 11/11 xanh** — `services/router/wind-model/tests/p3_2_profile_wiring.rs` (**9**, tầng gateway) + `runtime/wind-runtime/tests/p3_2_profile_runtime_wiring.rs` (**2**, tầng runtime, `scripted/main` offline). **Mutation tự kiểm: bỏ success arm thành `if false` → gateway 8/9 đỏ, runtime 2/2 đỏ** (`p3_2_profile_runtime_wiring.rs:208` "the model this turn called has a profile"), khôi phục xanh. Survivor duy nhất là `a_real_failure_is_recorded_without_a_tool_sample` — đúng, nó chỉ dùng failure arm. Còn nợ: **chưa chạm `agent/`**, **chưa có cost** (`ModelProfileTracker` không có trường cost; `Usage` chỉ đi kèm event), và version/retry chưa vào profile (retry đếm ở event `request_attempt`/`route_attempt`/`is_retry()`, không nằm trong `ModelOutcome`) | Capture success/failure, latency, tokens/cost và versions ở call lifecycle; request/attempt IDs dedupe retry | coverage success/failure/cancel/retry; trace completeness | request thật và counter đối chiếu; no request không là zero; failure/cancel không bị biến success |
| P3.3 Derived statistics rebuild | **PARTIAL — replay raw facts CÓ và được chứng minh bằng test; aggregates còn thiếu** | router + persistence | **Đo lại 2026-10-05, tự đọc `file:line`.** EMA update: `services/router/wind-model/src/routing/model_profile.rs:974-1030` (error `:993-998`, tool `:1008-1018`, latency `:1021-1025`), breaker độc lập `services/router/wind-model/src/routing/health.rs:272-310`. **Tiền đề trước đây là "chưa có raw facts để rebuild" — hôm nay đã hết:** P3.1 dựng bảng `model_request_attempts`, và `list_for_model` (`infrastructure/adapters/wind-adapters/src/persistence/model/attempt.rs:173`) **trước đó có 0 call site**, nay là đầu vào của replay. **Đã làm:** `infrastructure/adapters/wind-adapters/src/persistence/model/attempt_replay.rs` — `dispatch_order` (`:111`) tái dựng **thứ tự dispatch**, `rebuild` (`:127`) fold qua `record_observation` với `ProfilePolicy` truyền vào, `rebuild_from_storage` (`:144`) đọc store, `DerivedProfile::of` (`:174`) lấy 6 trường qua đúng accessor mà tracker phơi ra ngoài, `ReplayComparison` (`:192`) + `between` (`:208`) + `agrees()` (`:228`) + `disagreements()` (`:233`). **Ba điều chỉ ra bằng code chứ không phải bằng lời:** (1) **thứ tự là hợp đồng, không phải chi tiết** — `dispatch_order` cũng tie-break trên `request_id` rồi `request_attempt`, vì EMA nhạy thứ tự: cùng một tập mẫu, thứ tự khác → trung bình khác; và store đọc **newest-first** nên replay phải đảo. (2) **`agrees()` so sánh `f64` CHÍNH XÁC, cố ý không có tolerance** — hai bên chạy cùng phép toán trên cùng input cùng thứ tự, nên bất kỳ sai lệch nào đều nghĩa là chúng không dựng từ cùng bộ sự kiện; tolerance sẽ giấu đúng cái drift mà file này sinh ra để săn. (3) **cửa sổ bị chặn thì không phải lỗi store** — `list_for_model` có `LIMIT`, replay trên 10/40 mẫu là **một đại lượng khác**, nên `ReplayComparison` mang cờ `window_is_complete` thay vì báo mismatch. **Test evidence: 9/9 xanh** (`infrastructure/adapters/wind-adapters/tests/attempt_replay.rs`). **Mutation tự kiểm: 2 lần.** (a) đảo chiều sort → 3 test đỏ: `a_replay_reproduces_the_live_tracker_exactly` (báo lệch `latency_ema_ms` + `error_rate`), `folding_in_the_wrong_order_changes_the_average`, `the_store_reads_newest_first_and_the_replay_reverses_it`. (b) **xoá tie-breaker → SỐNG SÓT ở lần đầu** — đúng bài học fixture đặt xa biên: `history()` cách mỗi dòng 1 giây nên không bao giờ có tie, còn claim về tie thì chưa test. Đã thêm `attempts_in_the_same_millisecond_keep_their_attempt_order` + `same_millisecond_different_requests_order_deterministically`, chạy lại mutation (b) → đỏ đúng bởi `same_millisecond_different_requests_order_deterministically`. Khôi phục 9/9 xanh. **Sửa kèm:** `list_for_request`/`list_for_model`/`count` chuyển từ `&WriteTx` sang `&ReadConn` (`infrastructure/adapters/wind-adapters/src/persistence/model/attempt.rs:153,173,188`) — đọc mà đi qua `commit` thì xếp hàng sau writer thread rồi chặn; replay đọc cả cửa sổ trên request path, trả writer-round-trip cho mỗi lượt đọc là chi phí không đổi lấy gì. Tiền lệ: `infrastructure/adapters/wind-adapters/src/persistence/model/usage.rs:83`. **Còn nợ:** `success/repair/escalation rates` và `cost averages` **chưa có** — `ModelProfileTracker` không có trường cost (xem P3.2); replay hiện phục 3 metric mà tracker có. Replay **không** phục được `staleness` như một *quyết định* (đánh giá theo đồng hồ caller, `reading()` nhận `now_ms` ở `services/router/wind-model/src/routing/model_profile.rs:1089`), và **không** phục được identity-scoped record vì bảng không lưu 3 thành phần đó (P3.4 đã chốt không đổi write key). `rebuild_from_storage` **chưa có production call site** — nó là đường vào cho P4.3, không phải một hot path; chưa đo trên run thật | Rebuild từ raw facts ở `wind-adapters` (nơi có cả store lẫn `wind-model`), không nhét vào `wind-model` vì crate đó không có rusqlite. `policy` truyền vào `rebuild` chứ không default: replay với alpha khác tracker live so sánh hai đại lượng khác nhau, và cái "mismatch" sinh ra không nói gì về store | replay tái tạo **đúng bằng** (không tolerance) latency/error/invalid-tool-arg EMA + sample_count + latency_samples + tool_call_samples; `window_is_complete` phân biệt cửa sổ bị chặn với store hỏng; model không có row → profile chưa quan sát, **không** phải số 0 | **Test evidence: 9/9 xanh.** **Mutation: 2 lần, cả hai đều đỏ sau khi đủ fixture** (xem cột trên). **không sống sót ở lần chạy đầu sau khi bổ sung fixture tie.** Cửa sổ bị `LIMIT` cắt thì `window_is_complete = false` và `agrees()` có thể false **không phải lỗi** (`a_capped_window_is_reported_as_incomplete_rather_than_as_a_mismatch`) |
| P3.4 Identity + sample confidence | **PARTIAL — identity + confidence ĐÃ có, chưa ai dùng ở dispatch** | router | **Đo lại 2026-10-05.** `SampleIdentity` 7 thành phần (`services/router/wind-model/src/routing/model_profile.rs:186-207`, `storage_key()` `:268-283`, `from_storage_key()` `:287`), `UNKNOWN_REVISION` `:170`; `StatsConfidence` `:457-464`, `MetricReading` `:478-...`, `reading()` `:1089-1124` (mốc staleness ép `Low` bất kể `n` ở `:1112-1116`), `conservative()` `:1139-1148`, `record_identified()` `:961-967`. **Nhưng `record_attempt` vẫn gọi `record_observation(model_id, …)`** (`profile_instrumentation.rs:204-207`) — tức **key vẫn là `model_id` trần**, provider/instance đã thu thập (`record_attempt` nhận `provider_id`, `instance_id` ở `:189-191`) nhưng **không đi vào key**. Toàn bộ P3.4 hiện là API chưa có production call site. **Ràng buộc khi đổi write key — đo 2026-10-05, chưa ai ghi ra:** đổi `record_observation(model_id, …)` sang `record_identified(identity, …)` **không phải một sửa cơ học**. `record_identified` gọi `record_observation(&identity.storage_key(), …)` (`services/router/wind-model/src/routing/model_profile.rs:961-967`) nên storage key đổi từ `model_id` trần sang `profile-identity/v1\|…`. Và **read path dùng chính cái key đó làm danh tính**: `ModelProfileTracker::snapshots()` (`services/router/wind-model/src/routing/model_profile.rs:1163-1169`) duyệt `store.keys()` rồi gọi `snapshot(key)`, mà `snapshot` đặt `model_id: model_id.to_string()` (`:1154`) — tức trường `ProfileSnapshot.model_id` **chính là storage key, verbatim**. Đổi write key một mình ⇒ mọi snapshot trả về có `model_id` là chuỗi identity, và `runtime/wind-runtime/tests/p3_2_profile_runtime_wiring.rs:204-208` (`.find(|snapshot| snapshot.model_id == MODEL).expect("the model this turn called has a profile")`) **panic** — đó chính là bằng chứng wiring P3.2. Đường vào production: `runtime/wind-runtime/src/facade/models.rs:117-119 model_profiles()` → `profile_instrumentation.rs:258-261 snapshots()`. Phía đọc theo identity **đã có sẵn**: `services/router/wind-model/src/routing/model_profile.rs:1173-1178 identity_snapshot(identity, now_ms)`. **ĐÃ CHỐT 2026-10-05 — không đổi write key.** Ba lựa chọn (dual-write / sửa `ProfileSnapshot` mang identity / đọc qua `identity_snapshot`) bị loại cả ba, và lý do là thiếu dữ liệu chứ không phải vì khó: grep toàn cây `*.rs` cho `agent_version|tool_schema_version` chỉ trúng `model_profile.rs` và file test của nó — **không có ở `dispatch.rs`, `profile_instrumentation.rs`, `gateway.rs`, hay bất kỳ request type nào**. Router không biết agent build và tool contract là gì; nó chỉ nhận `request_id`/`model_id`/`provider_id`/`instance_id` (`profile_instrumentation.rs:184-200`). Nên khoá theo identity **hôm nay** sẽ đóng 3/7 thành phần bằng `UNKNOWN`, tạo ra một key trông như đã tách population trong khi thực chất chỉ là `model_id` được đổi tên — và `ProfileSnapshot.model_id` thành chuỗi identity, làm vỡ bằng chứng wiring P3.2. **Dual-write bị loại trước khi so sánh phương án khác**: hai key chứa một con số là đúng loại lỗi repo này cứ săn tìm, và nó không đổi được gì khi nguồn vẫn là `UNKNOWN`. Sửa `ProfileSnapshot` đã bị loại từ trước bởi chính comment `services/router/wind-model/src/routing/model_profile.rs:829-832` (`IdentitySnapshot` cố ý tách, `ProfileSnapshot` giữ nguyên hình dạng). **Việc còn lại đã giao đúng chỗ:** `ModelAttemptEvent` là chỗ mang raw fact (P3.1), aggregate identity-keyed sẽ được **dựng lại từ raw facts** ở P3.3 — đúng như P3.3 đã viết "EMA không là source of truth duy nhất". Con đường cấp 3 thành phần đó đi qua canonical request schema, mà `GenerationOptions` khai `#[serde(deny_unknown_fields)]` (`services/router/wind-model/src/domain/request.rs:18`) — đó là **thay đổi hợp đồng wire**, cần review riêng, không được tràu vào P3.4. **Bất đối xứng để ghi nhớ, chưa sửa:** `SampleIdentity::new` (`services/router/wind-model/src/routing/model_profile.rs:212-222`) đặt `model_revision = UNKNOWN_REVISION` nhưng `endpoint_profile`/`agent_version`/`tool_schema_version` = `String::new()` — nên một dòng đã lưu **không phân biệt được** "chưa bao giờ cấp" với "chuỗi rỗng". Không đổi, vì format key đã có version (`IDENTITY_KEY_PREFIX = "profile-identity/v1"`, `services/router/wind-model/src/routing/model_profile.rs:177`) và đổi marker là đổi format; ghi ra đây để P3.1/P3.3 chọn marker khi chốt schema lưu. Số test identity: **18** (`services/router/wind-model/tests/model_profile_identity.rs`, đếm bằng script, đọc bằng `storage_key()`). Lưu ý: việc **không** route theo profile là cố ý, không phải nợ của P3.4 — `docs/roadmap/WIND_AGENT_V2.md:333` đã ghi "Model selection chỉ tích hợp sau P3", và P4.3 mới là nơi tiêu thụ | EXTEND provider, model_id, model_revision_if_available, endpoint/profile, agent_version, tool_schema_version, time_window; revision thiếu ghi UNKNOWN | sample_count từng metric; staleness; stats_confidence | không gộp provider/revision/profile khác; n thấp → LOW + conservative fallback; minimum n/staleness pin trong config |
| P3.5 Tool-arg denominator và unknown | **PARTIAL — counters ĐÚNG, wiring ĐÚNG, còn 1 khoảng trống** | router + execution | **Đo lại 2026-10-05.** Mẫu số có điều kiện thật: `record_observation` chỉ tăng `tool_call_samples` khi `emission == ToolCallEmitted` (`services/router/wind-model/src/routing/model_profile.rs:1008-1018`), tử số cũng gated để không vượt mẫu số; `invalid_tool_arg_rate()` trả `None` khi mẫu số = 0 (`:708-713`). **Legacy `record` vẫn còn và suy emission từ outcome** (`:937-953`, `ToolEmission::inferred_from`) — nhưng dispatch **không** gọi nó: `profile_instrumentation.rs:204-207` gọi `record_observation`, và module doc `:38-56` giải thích đúng vì sao suy ra là sai theo hướng **giấu** defect. Failure luôn `ToolEmission::NoToolCall` (`services/router/wind-model/src/application/dispatch.rs:337`), nên policy deny không lẫn vào malformed arg. **Còn nợ:** revision/`agent_version`/`tool_schema_version`/`time_window` chưa có nguồn để điền vào identity (xem P3.4) | Kiểm actual tool emission/arg rejection ở runtime; không suy mọi response thành tool call; tách policy deny khỏi malformed arg | invalid calls/eligible actual emissions; missing samples | canary no-tool/success/invalid/denied/failed; 0 có mẫu số, None không coerced 0; acceptance run thực |

**Raw facts tối thiểu:** model, provider, model revision nếu có, endpoint/profile,
task class, workflow, effort, latency, input/output/cached tokens nếu có, cost,
success/failure, provider error, invalid tool argument, retry, timestamp,
agent version, tool schema version, prompt/contract version nếu khả thi. Token/
cost chưa biết là nullable với availability reason; không gán 0. Facts không
chứa secrets hoặc private reasoning. Raw event có identity + request/attempt ID;
EMA α/window/rebuild version thuộc config. Không chỉ persist EMA.

**Exit gate:** cùng task/điều kiện trên ít nhất hai model cho trace phân biệt,
durable raw facts đối chiếu request, replay stats và low-sample fallback pass.
Observability value được đo riêng, không cần ép telemetry làm solved rate tăng.

---

### Phase 4 — AUTO Control Plane

AUTO chọn workflow, effort, model, tool strategy, context strategy, parallelism
và escalation behavior. Dùng recommendation P2, telemetry P3; deterministic
runtime/policy/verification vẫn quyết định action. Laya/Jev nếu được dùng là
vai trò consumer/recommender của control plane, **mapping implementation
hiện tại UNKNOWN / NOT_VERIFIED**, không dựng authority thứ hai theo tên gọi.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P4.1 Workflow selection | TODO | runtime + agent | P2 typed recommendation; chưa triển khai AUTO path được chứng nhận | EXTEND bounded workflow choice, fallback manual | solved/VALID theo workflow; selection errors | shadow agreement/calibration và manual fallback; invariants giữ |
| P4.2 Effort selection | TODO | router + agent | `services/router/wind-model/src/domain/request.rs:31,60-67` validate effort | EXTEND chọn effort theo observed task-model results/budget | quality/cost/latency theo effort | uncertainty/thiếu sample → conservative manual; không suy validate là chọn |
| P4.3 Model selection | TODO | router | `services/router/wind-model/src/routing/health.rs:272-310`, `services/router/wind-model/src/routing/model_profile.rs:129-180` | EXTEND observed utility, giữ breaker/fallback chain | expected vs observed success, cost, latency, risk | identity/sample gate P3; toàn chain fail → explicit failure, không mất task |
| P4.4 Tool routing | TODO | runtime + execution | P2.6 + `tools/pipeline/execution.rs:301-311` | Consume bounded recommendation; executor tạo args; policy check cuối | 8 tool metrics P2.6 | OFF/ON/manual arms; không auto-grant, không bypass deny |
| P4.5 Context strategy | TODO | context + intelligence | `runtime_builder.rs:241-289` index/planner | EXTEND strategy từ metrics P5, giữ engine | tokens/task, refresh/churn, quality | A/B không stale context sau mutation; fallback có evidence |
| P4.6 Parallelism + escalation | PROPOSAL | runtime; USER cho delegation changes | `delegation/runtime.rs:507-515` child cap | Recommend bounded parallelism và escalation/retry/repair budget, giữ scheduler authority | cost, occupancy, conflicts, repairs, escalation | USER cho phép trước thay delegation semantics/source/tests/gates; cancellation/budget gates pass |
| P4.7 Cost-aware utility | TODO | router + evaluation | P1/P3 cung cấp observed facts | ExpectedUtility = expected_success - λ*cost - μ*latency - ρ*failure_risk; công thức là concept, weights/budget pin trước run | utility calibration; cost/solved; maintenance overhead | select based on observed task-model performance, not model prestige/tier alone; complexity chỉ feature; cheap-first là preference |
| P4.8 AUTO vs manual benchmark | TODO | evaluation + runtime | baseline agent P1 còn UNKNOWN | AUTO_SHADOW → AUTO_OPT_IN → A/B → AUTO_DEFAULT; log P2.7 fields và resolved choices | quality/cost/latency/tool errors; rollout rollback time | shadow không điều khiển; opt-in sau shadow evaluation; default chỉ sau Pareto/non-inferiority gate P2 và safety acceptance, có rollback manual |

Không hard-code HIGH_COMPLEXITY → expensive_model. Escalation dựa observed
failure/risk/verification và budget, không dựa prestige. Threshold, minimum
sample, fallback và promotion criteria phải có config version trước run.
**Exit gate:** AUTO vs manual report đầy đủ + shadow/opt-in/A/B evidence;
thiếu evidence hoặc fail → giữ manual, không promote AUTO_DEFAULT.

---

### Phase 5 — Context & Agent Loop

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P5.1 Đo context cost | TODO | context + agent | `runtime_builder.rs:241-289`; probe acceptance NOT_VERIFIED. **Đã audit 2026-10-05: TODO là đúng, nhưng dễ bị đếm nhầm — hãy đọc để khỏi tưởng đã có sẵn.** Có một bộ đếm `context_tokens` thật, nhưng repo tự gán nó cho **P21.4**, không phải P5.1: `run_state.rs:43` là `/// P21.4: estimated input tokens across the model steps of this turn.` và `execution_loop.rs:146` ghi cùng attribution. Nó cộng dồn ở `agent/wind-agent/src/execution/execution_loop/step.rs:182-184`, copy vào `CodingReport` ở `agent/wind-agent/src/execution/execution_loop.rs:401`, và **consumer duy nhất là in ra CLI** (`apps/cli/src/commands/tooling.rs:706`) — nên nó dừng ở stdout, không được ghi, không tổng hợp theo task, và **không denominator nào tính được từ đó**. Toàn repo `context_tokens` trong `*.rs` đo được **14 hit**, đúng bằng: `execution_loop.rs` 2, `execution_loop/step.rs` 2, `run_state.rs` 1, `apps/cli/src/commands/tooling.rs` 1, `runtime/wind-runtime/tests/context_economics_probe.rs` 7, và 1 assertion trong `runtime/wind-runtime/tests/p21_closed_loop.rs:296` nằm trong step `continue-on-error: true` (`ci.yml:165-167`). Không có chỗ nào tổng hợp. Deliverable của hàng (tokens/task, tokens/solved task, denominator đầy đủ) có **0 implementation**. Probe `phase_d_context_economics_probe` không được wire: grep `context_economics` trong `ci.yml` → **0 hit**, và `FAILURE_TAXONOMY.md:64` ghi rõ "chưa xác nhận, không gán vào S1". Ước lượng là `ceil(utf8_bytes/4)`, không phải tokenizer (`agent/context/wind-context/src/budget/token_budget.rs:3-4`, tự ghi "a real tokenizer is a later phase") — số tuyệt đối là proxy | Mở rộng thay vì viết mới | context tokens/task và context tokens/solved task | A/B quality non-inferior theo config P2; denominator đầy đủ |
| P5.2 Cắt context thừa | TODO | context + agent | `runtime_builder.rs:241-289` có index/planner | Theo telemetry | Δ tokens/task và tokens/solved task | Không tăng fail |
| P5.3 Loop nudge | TODO | context + agent | `complete.rs:180-218` có repair path; nudge test NOT_VERIFIED | Dùng tín hiệu P3 | Số nudge/turn | Nudge không thành vòng lặp |
| P5.4 Dedupe lặp | TODO | context + agent | Index reuse `runtime_builder.rs:247-250`; dedupe acceptance NOT_VERIFIED | Giữ, đo lại | Read trùng giảm | Không giấu read |

Giữ Context Engine, không rewrite. Đo thêm **duplicate read rate**, **context
refresh after mutation** (lag và fresh-read coverage), **working-set churn**.
`useful_context_ratio = context later referenced/acted upon / retrieved context`
là **EXPERIMENTAL** nếu attribution không đáng tin; ghi unavailable, không ép
metric. Mọi optimization A/B, cùng task/identity/threshold trước run.

**Exit gate:** report quality/tokens/tool errors với raw counts và uncertainty;
minimum task/run count theo config, không dùng ≥30 như chứng minh thống kê;
freshness/verification invariants pass, no benefit → giữ behavior baseline.

---

### Phase 6 — Delegation

> **OWNER: USER — WIP của người dùng. Không đụng.** Ghi vào roadmap để thấy vị trí, không phải
> để nhận việc.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P6.1 Join semantics | **WIP — user** | USER | `FAILURE_TAXONOMY.md:128-141`: 7 fail lịch sử, 480,58s | *Không sửa; inspect/report* | lịch sử 7 fail, hiện tại NOT_VERIFIED | Chủ sở hữu quyết định |
| P6.2 Tách khỏi gate chính | **PROPOSAL** | USER | 480,58s lịch sử; không claim mọi run | Tách hoặc chấp nhận | Thời gian gate | Chỉ USER chốt proposal và đổi test/CI gate; không hạ safety coverage |
| P6.3 Budget cap | **IMPLEMENTED; acceptance NOT_VERIFIED** | USER | `delegation/runtime.rs:507-515` enforce cap; default 8 NOT_VERIFIED | PRESERVE; inspect/benchmark | số refused/accepted đúng boundary cần đo | implementation có; test/gate thật + USER acceptance trước DONE |

Agent được **inspect / benchmark / report / propose**. Agent không sửa
delegation source, delegation tests, semantics hoặc gate nếu chưa có instruction
rõ từ USER. P6.2 là proposal, không giao cho roadmap executor tự làm.
**Exit gate:** USER quyết định; không tự đặt gate mới cho delegation.

---

### Phase 7 — Parity Protocol

Ba mode độc lập, không gộp thành một tuyên bố parity:

| Mode | Comparison | Mục tiêu / giới hạn |
|---|---|---|
| A — Harness comparison | WindAgent + Model X vs competitor CLI + cùng model/provider nếu hỗ trợ | Đo orchestration/harness; không match được model/settings → NOT_COMPARABLE cho A |
| B — Product comparison | WindAgent + cheap model vs Codex CLI + frontier/default coding model vs Claude CLI + frontier/default coding model | Kết quả người dùng; ghi model/settings thực của mỗi arm, không suy là harness parity |
| C — Cost-normalized comparison | Solved dưới budget/task, solved/$1, fixed wall time, cost/solved task | Budget ví dụ $0.05/task và $0.10/task chỉ là candidate thresholds; owner pin trong config trước run |

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P7.1 Chạy cùng bộ task theo mode | TODO | evaluation | P1 baseline agent UNKNOWN; P1 dataset/holdout contract | EXTEND runners cho A/B/C và run manifest | solved/VALID count/rate từng arm/mode; excluded counts | cùng dataset/task SHA, target repo và oracle; khác điều kiện ảnh hưởng kết quả → NOT_COMPARABLE hoặc giới hạn explicit |
| P7.2 Bóc sai khác | TODO | evaluation | `FAILURE_TAXONOMY.md:51-72` là taxonomy software, không đủ agent failures | EXTEND agent failure taxonomy + mapping primary/secondary tags | model/tool/context/verification/external/harness fail counts | mỗi fail có primary hoặc explicit UNKNOWN; secondary overlap; không gán external fail vào model |
| P7.3 Đo đánh đổi và uncertainty | TODO | evaluation | Proposal; chưa có competitor run evidence | Report raw counts/rates, run variance, median cost/latency nếu phù hợp và uncertainty | quality/cost/latency theo mode; paired delta/interval | config/statistical method preregistered, budget và equivalence đạt; dataset nhỏ ghi PRELIMINARY, không PARITY |

**Pinned run manifest bắt buộc:** dataset SHA, task IDs, target repo SHA,
agent SHA/version, model, provider, context limit, effort/reasoning settings,
timeout, cost/token ceiling, retry allowance, network policy, filesystem policy,
tool permissions, CPU/RAM nếu ảnh hưởng, oracle version, harness version,
run count, random seed nếu có, timestamp. Unknown revision hoặc setting được
ghi UNKNOWN với impact; không claim environment tương đương nếu chưa chứng minh.
Ghi config digest, arm/cohort và execution traces; không gom r1/c1 âm thầm.

**Statistical discipline:** binary solved/failed phải có raw numerator/denominator
và rate. Run lặp báo variance và task IDs đỏ, không chỉ equal score. Báo interval/
uncertainty theo method trước run; repeated runs của cùng task không coi là task
độc lập mới. N ≥ 30 là coverage floor có thể cấu hình, không bảo đảm statistical
power. Không kết luận mạnh từ 1/10 vs 2/10. Dataset nhỏ/interval quá rộng →
PRELIMINARY / INCONCLUSIVE; report cả missing/blocked và sensitivity nếu cần.

**Exit gate:** đủ manifest/equivalence + report ba trục theo từng mode, mọi fail
có primary/UNKNOWN, uncertainty được công bố. Chỉ dùng PARITY trong mode đã
đạt acceptance criteria đăng ký trước; không suy parity sản phẩm từ mode A/C.

---

## 3. Rủi ro

| Rủi ro | Dấu hiệu sớm | Giảm bằng |
|---|---|---|
| Tối ưu cái chưa đo | Sửa code trước khi có `X` | Phase 1 chặn Phase 2 |
| Đo sai rồi tin | Con số đẹp, không tái lập được | Method kèm mọi số |
| Tắt fail-closed cho xanh | 25 fail biến mất sau một dòng config | `FAILURE_TAXONOMY.md` §4.2 liệt kê 3 lựa chọn kèm đánh đổi |
| Đo lại đường production | Tuyên bố "đã sẵn sàng" không kèm số | Chỉ nói *đã wired* / *chưa chứng nhận* |
| Registry thứ hai | Capability lạ xuất hiện ngoài `CAPABILITY.toml` | Gate catalog |
| Tối ưu trên tập thử quá nhỏ | Kết luận từ 10 task | Raw counts, repeat variance và interval; sample/run plan trước run |
| Benchmark harness hỏng | Oracle < 100% | **Oracle phải xanh trước** |
| Gate đỏ vì WIP | `delegation_join_production` 480s | P6.2 chỉ là proposal, USER chốt |

---

## 4. Definition of Done

Một item DONE phải có **STATUS / OWNER / EVIDENCE / CHANGE / METRIC / GATE**.

- **IMPLEMENTED:** source tồn tại; không tự suy WIRED.
- **WIRED:** có call path/runtime binding đã mở đọc; không tự suy TESTED.
- **TESTED:** test/gate thực sự chạy với log, SHA/config/exit rõ; test file có
  trong repo không đủ.
- **ACCEPTANCE_PASS:** metric/gate của item đạt trên đúng phạm vi đã đăng ký.
- **PRODUCTION_READY:** acceptance, safety, durability, rollout/recovery và
  operational evidence đầy đủ; WIRED không suy ra PRODUCTION_READY.

DONE cần metric thu được, gate chạy thật và owner acceptance đúng phạm vi.
BLOCKED_EXTERNAL không DONE; thiếu metric không DONE; implementation chưa wired
không DONE cho wiring; wired chưa acceptance-tested không PRODUCTION_READY.
TODO/PARTIAL/PROPOSAL có thể ghi UNKNOWN trong EVIDENCE nhưng phải có metric và
gate tương lai cụ thể. Không dùng dấu “—” để thay yêu cầu nghiệm thu.

## 5. NON-NEGOTIABLE INVARIANTS

Các dòng sau là ràng buộc phải giữ/acceptance-test cho mọi extension, không phải
tuyên bố tất cả đã PRODUCTION_READY. Decision Engine/AUTO không được bypass.

| Invariant | Evidence implementation/contract đã mở đọc | Gate của extension |
|---|---|---|
| Outside-workspace hard deny | `policy/engine.rs:62-75`; `config/policy.toml:9` | không recommendation nào vượt workspace authority |
| Sandbox unavailable fail-closed nếu policy yêu cầu | `policy/engine.rs:77-94`; `config/policy.toml:10` | unavailable + mutation bị deny; không tắt cờ để score xanh |
| Destructive actions theo approval policy | `config/policy.toml:6-23`; authority `ARCHITECTURE.md:97-98` | model không cấp permission/approval; kiểm actual destructive paths trước production |
| Mutation requires verification | `complete.rs:222-240` | effects không verification không COMPLETED; acceptance chạy thật |
| Completion fail-closed | `complete.rs:199-240` | thiếu/failed verifier không success |
| Tool effect receipts | `tools/pipeline/execution.rs:490-525` | effect/execution outcomes tách; unknown không retry mù; persistence gate cần chạy |
| Cancellation semantics | `tools/pipeline/execution.rs:301-311`; `cancellation/durable.rs:40-76` | cancel request không đồng nghĩa process/provider đã dừng; race/cleanup acceptance |
| Capability catalog single source of truth | `ARCHITECTURE.md:186-210,278-289` | CAPABILITY.toml → generated catalog; --check xanh; không registry thứ hai |
| SQLite durability không bypass | `connection.rs:45-75` | raw/decision facts đi owner persistence port; crash/recovery gate, không thay bằng JSONL |

Short paths: `policy/engine.rs` dưới `runtime/security/wind-security/src/`;
`complete.rs`, `state.rs`, `cancellation/` dưới `agent/wind-agent/src/`;
`model_profile.rs`, `health.rs` dưới `services/router/wind-model/src/routing/`;
`request.rs` dưới `services/router/wind-model/src/domain/`;
`runtime_builder.rs` dưới `runtime/wind-runtime/src/composition/`;
`delegation/runtime.rs` dưới `runtime/wind-runtime/src/`;
`connection.rs` dưới `infrastructure/platform/wind-platform/src/database/`;
`tools/pipeline/execution.rs` dưới `infrastructure/adapters/wind-adapters/src/`;
`run_bench.py` dưới `evaluation/bench/`;
`tasks/mod.rs` dưới `evaluation/wind-evaluation/src/`.

## 6. Architecture Decision Boundaries

| Loại | Quyền thay đổi |
|---|---|
| Existing invariant | PRESERVE; chỉ thay khi ADR/evidence và owner authorization phù hợp; không suy layout mới đẹp hơn là lý do rewrite |
| Proposed extension | Bounded work theo phase, dùng foundation hiện hữu, owner và metric/gate rõ; chưa claim architectural requirement |
| Experimental | Benchmark/shadow, disabled khi thiếu evidence; Decision Engine = EXPERIMENTAL → EXTENSION nếu benchmark pass |

AUTO control plane cũng là extension có rollout evidence; telemetry extension
có observability value riêng. Việc thiếu routing quality không cho phép bỏ
breaker/security/catalog/SQLite. Review này chỉ sửa Markdown và generated HTML,
không sửa production, tests, CI, schema hoặc delegation.

## 7. Stop / Kill Criteria

Mọi experiment/subsystem mới và extension đáng kể có stop rule. Config trước
run phải khai N valid tasks, run/sample plan, benefit/overhead/complexity budgets,
time/cost limit và người chốt. Nếu config chưa đủ hoặc evidence không đủ,
không promote; dừng campaign theo budget, ghi INCONCLUSIVE.

| Experiment / extension | Stop / kill condition | Quyết định |
|---|---|---|
| Decision Engine + Tool Routing (P2) | Sau ≥N VALID theo config: quality không tăng, cost không giảm, tool errors không giảm, complexity/maintenance tăng vượt budget; hoặc bất kỳ invariant violation | giữ disabled hoặc REMOVE experiment qua owner decision; không giữ vì sunk cost; thiếu power là INCONCLUSIVE, không claim no effect |
| Benchmark Foundation extension (P1) | Leakage, behavioral oracle không lành, coverage/runner identity không đầy đủ, harness failures quá budget | stop scoring/paid calls, sửa harness/admission trước; PRESERVE evaluator/loader, không quay sang rewrite |
| Telemetry extension (P3) | Missing events/identity không thể reconcile, privacy/durability violation hoặc overhead vượt budget | stop routing use; sửa instrumentation; giữ observability nếu completeness/rebuild/diagnostic value đạt dù solved score không tăng |
| AUTO control plane (P4) | Non-inferiority/utility hoặc safety gate fail, low confidence/stale stats, budget exceeded | rollback manual; không AUTO_DEFAULT; đánh giá từng selection strategy riêng |
| Context/loop experiments (P5) | Không lợi ích theo A/B, freshness/quality regression hoặc attribution không đáng tin | revert optimization; useful_context_ratio experimental/unavailable; giữ Context Engine |
| Delegation proposals (P6) | Điều kiện do USER quyết định | agent chỉ report/propose; không sửa gate/semantics |
| Parity campaign extension (P7) | Không match environment/mode, holdout contamination, uncertainty không đủ hoặc hết budget | NOT_COMPARABLE / PRELIMINARY / INCONCLUSIVE; không claim PARITY |

## 8. Remaining UNKNOWN và giới hạn

- Baseline năng lực agent X và actual provider/runtime calls: chưa được review
  này đo; software pass rate không thay thế được.
- Production wiring/raw durability của model profile; full composite identity,
  tool emission denominator và rebuild từ raw events chưa acceptance-tested.
- Behavioral oracle, end-to-end holdout isolation, dataset đại diện và CI run
  artifact của benchmark tiers chưa chứng nhận.
- Cause S7/context probe, cause adapters failure và delegation join hiện tại
  chưa xác nhận; USER giữ ownership delegation.
- Snapshot worktree/SHA giữa CURRENT_STATE/BASELINE và “P0 đóng” header cũ
  chưa reconcile. Các record P0 là lịch sử; không claim toàn checkout xanh.
- ADR-022 còn wording output/5 trường và các số stale; cần owner cập nhật
  governance record, review này không sửa ADR ngoài scope đã cho phép.
- Laya/Jev mapping, competitor model/settings và environment equivalence chưa
  verified. Không có evidence parity campaign ở review này.

Roadmap không hứa lịch Phase 1→7, không suy readiness từ số LOC hoặc deny đúng.
Kết quả review: **ROADMAP_READY_WITH_KNOWN_GAPS** — dùng để thực thi evidence →
experiment → measurement → decision → promotion; không phải production verdict.

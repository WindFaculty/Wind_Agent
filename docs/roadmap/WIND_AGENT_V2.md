# WIND_AGENT_V2 — Lộ trình brownfield

> **Nguồn sự thật:** file Markdown này. File HTML là **sản phẩm sinh ra**
> (`python scripts/render-v2-roadmap.py`), không sửa tay. Sửa HTML mà không
> sửa file này thì thay đổi bị mất khi regenerate.
>
> **Snapshot lịch sử:** `fd43bc0` (2026-10-03); record P0 nhắc `8de9241`
> (2026-10-04) được giữ riêng với record hiện tại.
> **P0 cập nhật:** 2026-10-06, dirty scope explicit; CLOSED_WITH_USER_CI_WAIVER; hosted CI WAIVED_BY_USER.
> **Ground truth:** [`CURRENT_STATE.md`](CURRENT_STATE.md) ·
> [`BASELINE.json`](BASELINE.json) · [`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md)
> **Quyết định kiến trúc:** [`ADR-022`](../adr/ADR-022-roadmap-v2-back-into-tracking.md)

---

## Kết quả thực thi 2026-10-06

**Trạng thái: PARTIAL_WITH_EXTERNAL_BLOCKER, không phải hoàn tất V2.**
Checkout hiện tại dirty; snapshot/hashes và các lệnh thực chạy nằm trong
[`evidence/v2_execution`](../../evidence/v2_execution). Các record correctness
2026-10-03 bên dưới là lịch sử, không cộng vào test totals hiện tại.

Theo yêu cầu mới nhất, worker chỉ dùng **OpenCode CLI `opencode/space-bunny-free`**;
không dùng Claude CLI hay sub-agent Codex trong lượt tiếp tục này. Các lần lỗi
và patch chưa đủ của worker được giữ trong log; exit 0 không tự chứng nhận hoàn tất.
Root đã rà code, sửa lỗi tích hợp và chạy test serial. Runner OpenCode có 43 pass /
1 symlink skip; 19 parity checks pass; một live source-QA smoke `kernel` solved.
Smoke không phải baseline WindAgent hay coding parity.

P3.4 có optional caller provenance truyền riêng khỏi protocol request và lưu
trong cùng SQLite attempt row qua migration 0016; 7 test persistence/upgrade pass.
Production caller chưa truyền metadata, profile dispatch vẫn legacy. P5 có
runtime measurement tap với 14 adapter + 5 runtime + 2 collector unit tests pass;
40 measurement tests và full wind-context xanh. Tap không giữ prompt/payload,
churn ghép đúng task, failed mutation và hash thiếu giữ uncertainty.

P1 baseline agent vẫn UNKNOWN: chưa đủ live run/coverage/repeats. P2 experiment,
P4 AUTO và P5 optimization chưa được promote; P6 thuộc USER. Hosted CI được
người dùng miễn chạy; two-model telemetry campaign, production identity wiring
và coding parity vẫn còn nợ. Space Bunny Alpha từng trả `endpoints=[]` / HTTP 404.
Người dùng đã chọn Ling `inclusionai/ling-3.1-flash` qua OpenRouter cho P1:
endpoint probe đầu HTTP 200, nhưng các campaign thật (8 worker rồi 1 worker)
bị RATE_LIMIT. Probe sau đó xác nhận HTTP 429 từ shared pool upstream của Novita;
không quy lỗi này cho quota tài khoản. X giữ null, không chạy repeat 2–3 của run lỗi.
Probe phục hồi HTTP 200 cho phép một campaign mới, nhưng campaign đó cũng bị
RATE_LIMIT và dừng trước repeat 2–3. Giữ riêng cả ba campaign đã thử, không gộp
chúng thành ba repeat. Tracking mới tại `BASELINE.json.current_p1`,
`evidence/v2_execution/p1/progress.json`.
SQLite hiện có 16 migrations / 39 domain tables / 46 indexes.
Chi tiết acceptance và log ở `evidence/v2_execution/execution-report.json`.
Workspace compile `--all-targets --all-features --locked` có evidence local trước đó.
P0 đã chạy đầy đủ workspace all-features: 2931 pass / 11 fail / 18 ignored;
ground truth đóng với CI waiver, không claim correctness xanh. Clippy mới dừng
ở USER-owned join; các crate sau đó chưa được chứng nhận bởi lượt Clippy này.
Xem `FAILURE_TAXONOMY.md` và log của từng check.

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
| 13 | Benchmark harness | **EXTEND** | `evaluation/bench/run_bench.py:252-257` đã có loader; `wind-evaluation/src/tasks/mod.rs:20-50,139-181` đã có split/holdout guard. RESTORE chỉ áp cho artifact cũ nếu có evidence lịch sử, không cho toàn bộ subsystem hiện tại |

### Review claim hiện tại

Đường dẫn ngắn trong evidence được phân giải theo bảng subsystem hoặc link
nguồn. Review ngày 2026-10-04 trên worktree đang dirty; **không re-run test
workspace, không gọi số lịch sử là acceptance hiện tại**.

| Claim trong roadmap trước review | Kết luận | Source evidence / phương pháp |
|---|---|---|
| 37 crate nhưng ground truth 38/38 | INCOMPLETE | `BASELINE.json:23-29` ghi 38 member; giữ số lịch sử kèm phạm vi từng run, không gộp hai SHA thành một run workspace |
| 57/58 failure đều do môi trường trừ một code bug | FALSE | `FAILURE_TAXONOMY.md:51-72,128-141`: 48 environment + 7 WIP + 1 code + 1 unknown = 57; adapters thêm 1 failure, evidence nguyên nhân cần kiểm lại |
| Model telemetry chưa có, grep EMA bằng 0 | FALSE | `services/router/wind-model/src/routing/model_profile.rs:129-180,335-385` có EMA/sample count; chưa chứng nhận wiring/raw durability |
| Harness không có vì tên MicroBench/WindBench không xuất hiện | FALSE | `evaluation/bench/run_bench.py:252-257` và `wind-evaluation/src/tasks/mod.rs:20-50` có implementation; grep tên không chứng minh vắng capability |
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

**Mục tiêu:** có số đo đúng trước khi đổi kiến trúc V2. **Cấm:** thay đổi kiến trúc.
**Lượt 2026-10-06:** ground truth local đã đo trọn; P0 **CLOSED_WITH_USER_CI_WAIVER**.
Hosted CI **WAIVED_BY_USER** theo quyết định người dùng tại
`evidence/v2_execution/p0/user-decision.json`. P0 không đồng nghĩa với workspace xanh hoặc baseline năng lực agent.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P0.1 Chốt SHA + worktree | MEASURED | roadmap owner | `evidence/v2_execution/p0/initial-ground-truth.json`, `tested-ground-truth.json` | Giữ USER WIP; đối chiếu hash trước/sau test | `212cf93c22d5`, dirty; Rust/migration không đổi | Scope explicit; không claim clean commit |
| P0.2 Đếm quy mô + method | MEASURED | roadmap owner | `scripts/capture-v2-ground-truth.py`; `BASELINE.json.current_inventory` | Đếm LF trong mười vùng source/test, hash từng file | 314406 LOC / 1085 Rust files; 37 members / 20 manifests | Không trộn LOC lịch sử gồm spikes |
| P0.3 Đếm bảng/index | MEASURED + LOCAL PASS | persistence owner | `checks/p0-schema-counts.log`; `BASELINE.json.persistence` | Apply SQL vào SQLite, query sqlite_master | 16 migrations / 39 domain tables / 46 indexes | Ledger schema_versions tách riêng; drift fail-closed |
| P0.4 Xác nhận phần không có | MEASURED — scope + UNKNOWN explicit | roadmap owner | `evidence/v2_execution/p0/absence-review.json`; source/call paths đã đọc | Review sáu subsystem; sửa false absence telemetry/harness/context observer | PRESENT/PARTIAL và giới hạn từng record | Không suy absence toàn repo từ zero symbol/glob hits |
| P0.5 Test workspace | MEASURED FULL; correctness FAIL | runtime + evaluation | `checks/p0-workspace-all-features-host.log`; `p0/workspace-summary.json` | Chạy host Windows, all-features/no-fail-fast/serial; compiler-artifact + metadata đối chiếu target | 2931 pass / 11 fail / 18 ignored; 294 targets | Header/result khớp; tất cả binary và doctest dự kiến được chạy |
| P0.6 Phân loại failure | MEASURED — UNKNOWN explicit | evaluation; USER cho P6 | `FAILURE_TAXONOMY.md`; `p0/workspace-summary.json` | Primary riêng khỏi secondary tags; không suy flake khi thiếu retry evidence | Environment 0 / Code 2 / WIP 0 / UNKNOWN 9 | Primary sum = 11; các gate/launch failure ghi riêng |
| P0.7 Chạy trọn wind-adapters | MEASURED FULL; correctness FAIL | adapters + evaluation | `p0/workspace-summary.json.wind_adapters`; cùng raw workspace log | Subset được map bằng executable/package, không cộng trùng | 364 pass / 4 fail / 1 ignored; 39 targets | Full crate correctness; không phải agent benchmark |
| P0.8 Sandbox cho CI | IMPLEMENTED + LOCAL AVAILABLE; HOSTED WAIVED_BY_USER | security + CI owner | `.github/workflows/ci.yml`; `scripts/check-sandbox-evidence.py`; `p0/sandbox-capability.json`; `p0/user-decision.json` | Giữ job riêng + hard deny; chỉ AVAILABLE khi sáu test confinement thật pass; upload log/JSON khi fail | 31 classifier checks; sáu probe thật trên host | Người dùng miễn hosted CI; không claim hosted pass; không tắt deny để xanh |
| P0.9 Chốt phạm vi file sửa | MEASURED — dirty scope explicit | USER + roadmap owner | Snapshot hash trước/sau; catalog/architecture trong log hiện tại | Giữ WIP; không revert để tạo tree sạch giả | Hash Rust/migration khớp; catalog và architecture được chạy thật | Dirty được khai rõ; strict fmt/clippy có verdict/log riêng |
| P0.10 ADR roadmap | ACCEPTED + RECONCILED | roadmap owner | `docs/adr/ADR-022-roadmap-v2-back-into-tracking.md` | Sửa attribution lịch sử, ba measurement outputs, OWNER và dirty scope | Sáu trường; Markdown nguồn + HTML generated | ADR là governance prerequisite, không là output đo thứ tư |

**Canonical measurement outputs:** `CURRENT_STATE.md` · `BASELINE.json` ·
`FAILURE_TAXONOMY.md`. Log/snapshot/JSON hỗ trợ kiểm chứng; ADR-022 là governance.
`python scripts/reconcile-p0-ground-truth.py` tái sinh ba output từ evidence đã
chốt; chuỗi lệnh đo lại ở `BASELINE.json.current_p0.reproduce`.

**Exit:** phép đo local đủ SHA/scope, target coverage, adapters trọn và partition
có UNKNOWN rõ ràng. Quyết định sandbox đã ghi và classifier đã kiểm chứng local.
**Hosted CI: WAIVED_BY_USER.** P0 đóng theo phạm vi người dùng chấp nhận; không còn yêu cầu publish/chạy CI.
Không diễn giải test đỏ là partial run; cũng không diễn giải phép đo đầy đủ là
workspace acceptance xanh. Các số 2.452/57/17 và 317/1/1 trong record trước là
lịch sử; không cộng vào run này.

---

### Phase 1 — Benchmark Foundation

**Mục tiêu:** `Current WindAgent baseline = X` trên task năng lực agent thực,
trước Decision Engine. Giữ harness/evaluator hiện hữu, không sửa hành vi agent
để làm baseline đẹp. Không còn task chạy `wind-adapters` trong Phase 1.

Review đếm bằng `Path('evaluation/tasks').glob('*/task.toml')` và
`glob('*/oracle.json')`: **33 task manifest + 33 oracle**. Loader đã có ở
`evaluation/bench/run_bench.py:252-265`. Số lượng fixture không chứng minh đây là 33 coding task
đại diện. Phải khảo sát task mix, grading và runtime path trước khi đo X.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P1.1 Loader và harness composition | LOCAL CONTRACTS VERIFIED; coding scope PARTIAL | evaluation | `checks/p1-admission-integrated.log`; `checks/p1-requirement-admission.log`; `evaluation/wind-evaluation/src/tasks/mod.rs:20-50` | EXTEND task_loader, workspace_provisioner, agent_runner, oracle_runner, scorer, reporter theo port/convention hiện có | load coverage; workspace isolation; runner exit classification | task malformed/empty fail-closed; lỗi provision/runner không phát agent score; contract run thực |
| P1.2 Dataset có điểm số và split | **PARTIAL — SPLIT GATED, grading còn nợ** | evaluation | Split vocabulary lấy từ Rust (`evaluation/wind-evaluation/src/tasks/mod.rs:20-27`), loader từ chối split không có trong từ vựng / trùng `task_id` / split rỗng. Guard `check_split_contract.py` 26 check EXIT=0. Cây thật: **DEVELOPMENT=16, REGRESSION=10, HOLDOUT=7** (quy tắc `sha256(task_id)[:8] % 100` → 60/85/100, chỉ đọc `task_id`, không đọc kết quả). **Drift gate đã bịa lỗ hổng và đã vá**: mọi check trước đó chạy trên bản sao mà chính guard ghi đè bằng `FIXTURE_SPLITS` (`26/4/3` — số của guard, không phải của repo), nên sửa `router` REGRESSION→HOLDOUT vẫn 4 guard xanh. Nay có `check_committed_tree_matches_the_rule()` :659, gọi từ `check_split_contract.py:778`; mutation-verified 2 chiều | EXTEND behavioral grading phía host; task mix đại diện | task IDs/digest mỗi split; contamination checks; raw solved/VALID count | split được pin trước run; agent không đọc hidden answers; holdout không dùng tuning; grading không do model tự chấm |
| P1.3 Behavioral oracle | PARTIAL — source-QA behavioral oracle IMPLEMENTED + LOCAL PASS | evaluation | evaluation/bench/source_qa.py:177; evaluation/bench/run_bench.py:2518; evaluation/reports/p15/20261005T165409035518Z/oracle-preflight.json | Giữ admission trước run; host attestation và executable Rust probes độc lập model; record coherence-only cũ là lịch sử | 31/31 VALID source-QA tasks qua behavioral preflight; 241/241 coherence checks là số riêng | Source identifier QA không là coding repair/editor acceptance; oracle không thay agent baseline; zero selected tests không được pass |
| P1.4 Coding-agent runtime runner | INSTRUMENT LOCAL VERIFIED; Ling campaign BLOCKED | runtime + evaluation | `runner/runtime_runner.py`: `provider_measured_a_model()` :705, `_negated()` :625, `grade()` :641, emit cờ tại :881; `NON_MEASUREMENT_EXIT = 3` :96. Guard `check_runtime_runner.py` 65 check EXIT=0, đánh binary thật; các check mới ở :401 (ghim literal 3), :580 (phủ định), :589 (token), :809 (lý do). **Ba lỗi đã sửa sau phản biện đối kháng, đều mutation-verified**: (a) `is_model_measurement` từng hằng cứng `True` — SAI, vì `config/providers.toml` ship `provider="scripted"`; (b) `grade()` khớp chuỗi trần chấp nhận **phủ định**; (c) guard exit-code tự đọc hằng từ module đang kiểm thử (tautology). `score_kind` = `runtime_path_pass_rate`, **không** phải model measurement | EXTEND: provider thật + trace execution → verification | actual model_request_count; coverage; solved/VALID; tool/cost/latency traces | chứng minh runtime path thực, không chỉ runner gọi model trực tiếp; không score khi không/thiếu verdict; lỗi harness được tách |
| P1.5 Chốt baseline agent X | BLOCKED — source-QA scope | evaluation | `evidence/v2_execution/p1/progress.json`; `evaluation/reports/p15/20261006T104904422050Z/p15-runtime-openrouter_inclusionai_ling-3.1-flash-summary.json` | Model người dùng chọn Ling qua OpenRouter; WindAgent runtime, 1 worker, 3 repeats; receipt exit/hash raw artifact; giữ lịch sử lượt 8 worker bị rate limit | score=null; baseline chưa được nghiệm thu | Coverage/physical request/oracle/identity fail-closed; source-QA không là coding repair |
| P1.6 CI benchmark tiers | LOCAL IMPLEMENTED; HOSTED WAIVED_BY_USER | evaluation + CI owner | `evaluation/bench/ci_tiers.py`; `.github/workflows/ci.yml`; `evidence/v2_execution/ci/report.json` | PR smoke 7 task, nightly 31 VALID offline; release manual full VALID, 3 repeats, explicit credential/profile/model | Smoke 54/54 và nightly 241/241 instrument checks; agent score=null | Người dùng miễn hosted CI; không claim hosted/live release pass; offline gate không phải model quality |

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

**Đã có phép đo thật, chưa có baseline được nghiệm thu.** Người dùng đã cho
phép chạy qua KiraAI. [Run đầu](../../evaluation/baselines/p15/20261005T120445526010Z/p15-runtime-kira_mimo-v2.6-flash-sale-r1.json)
có 31 VALID task, 19 PASS, 10 FAIL, 2 ERROR; protocol dừng trước repeat 2–3,
không tính rate trên các survivor và giữ score null.

[Remediation 12 ca](../../evaluation/reports/p15/20261005T144241158260Z/results.md)
hoàn tất 9 PASS, 3 FAIL, 0 ERROR theo contract v1. Key Compaction v1 của Codex
nhầm budget toàn request với history share; contract v2 sửa thành
`PackBudget::history_cap` theo câu hỏi/source và thêm probe history share.
[Adjudication offline](../../evaluation/reports/p15/20261005T144241158260Z/regrade-v2.json)
giữ artifact thô, đạt 10 PASS/2 FAIL; không gọi model hoặc promote baseline.

Source QA dùng profile chỉ đọc, filter schema và kiểm dispatch/resume; budget
tool ghi tiến triển theo batch, giữ hard ceiling. Harness giữ answer đầy đủ,
reason và diagnostics theo turn; crate index chỉ đọc manifests tracked.
Bản sửa đã qua 199 unit test agent, 12 test G04 runtime và
[oracle v2 31/31](../../evaluation/reports/p15/20261005T150643166949Z/oracle.json).

Người dùng cấp quyền bổ sung sau lần review từ chối ngoài scope 12 ca.
[Recheck Research/Skills](../../evaluation/reports/p15/20261005T152925304643Z/results.md)
đã chạy: **Skills PASS, Research FAIL, 0 ERROR**. Cả hai turn Completed, mỗi
ca 6 tool call; Research còn nhầm `VerificationResult` của SDK với `Verdict`
của report. Có 10 physical attempts, 8 success, 2 TIMEOUT, cost null.
Quyền chạy hai ca này đã được giải quyết; không còn blocker approval cho lượt đó.

**P1.5 vẫn BLOCKED**, `baseline X = null`. Research còn FAIL và chưa có protocol
full population đủ ít nhất 3 repeats cùng identity. Không gộp các campaign
remediation thành một run 12/12 hoặc suy ra baseline từ chúng.

#### Ghi chép lịch sử trước các lượt live

Phần dưới ghi trạng thái chuẩn bị ban đầu, không phải trạng thái hiện tại;
blocker permission và subset 30/33 đã được thay bằng protocol source QA v2
31 VALID/2 INVALID như evidence phía trên.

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
| P2.3 Capability catalog | IMPLEMENTED + LOCAL MAPPING GATE PASS | adapters + runtime | `infrastructure/adapters/wind-adapters/src/intelligence/architecture.rs:21`; `checks/catalog-area-final.log`; `scripts/check-capability-coverage.py` | Resolve exact crate membership từ generated catalog, gồm nested intelligence và shared apps root; exempt/foreign giữ root, không đoán owner | 33 covered, 4 declared exemptions; 4 mapping tests pass | CAPABILITY.toml là source, catalog --check; mapping không cấp permission |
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
| P3.1 Durable raw facts và loss diagnostics | PARTIAL — existing store + diagnostic extension | router + persistence | `services/router/wind-model/src/application/profile_instrumentation.rs:192`; `migrations/sqlite/0015_model_request_attempts.sql`; `runtime/wind-runtime/tests/p3_1_attempt_persistence_runtime_wiring.rs`; `checks/runtime-persistence-facade-final.log` | Expose observed/persisted/refused/unconfigured/tail evictions và retained SQLite row count; NoAttemptSink không được coi durable | 4 adversarial counter tests + 4 runtime persistence tests pass; quiescent fixture đối chiếu observed/persisted/row count | Retained rows chịu retention và writer khác; không là lifetime count/billing; counter zero không chứng nhận sink health |
| P3.2 Instrument mọi model request | PARTIAL — gateway/runtime wiring verified, metadata chưa đầy đủ | router + runtime | `services/router/wind-model/tests/p3_2_profile_wiring.rs`; `runtime/wind-runtime/tests/p3_2_profile_runtime_wiring.rs`; `checks/runtime-profile-final.log` | Giữ success/failure/retry attempt recording; thêm read-only model_observability facade | 9 gateway tests + 2 runtime tests pass; cost/provenance/cancel completeness UNKNOWN | Không đổi routing; chưa có two-model live trace acceptance |
| P3.3 Derived statistics rebuild | PARTIAL — existing replay API, production acceptance chưa đạt | router + persistence | `infrastructure/adapters/wind-adapters/src/persistence/model/attempt_replay.rs:111`; `:127`; `:144` | Preserve replay, explicit window completeness; không dựng identity/cost chưa lưu | Replay latency/error/tool metrics; identity/repair/escalation/cost chưa có | Thứ tự tie request_id trong fixture chưa chứng minh thứ tự live concurrent dispatch; cần reconcile raw/global order trước acceptance |
| P3.4 Identity + sample confidence | PARTIAL — gateway API + durable metadata verified; production caller và profile dispatch còn nợ | router + persistence | `services/router/wind-model/src/domain/provenance.rs`; `services/router/wind-model/tests/p3_4_caller_provenance.rs`; `infrastructure/adapters/wind-adapters/tests/p3_caller_provenance_store.rs`; `migrations/sqlite/0016_model_attempt_caller_provenance.sql` | Optional metadata riêng khỏi ModelRequest; cùng fact cho retry/failure, cùng transaction/PK trong SQLite; không suy identity | 6 gateway + 7 persistence/upgrade tests pass | Production caller chưa truyền metadata; profile key legacy; không dùng để AUTO route |
| P3.5 Tool-arg denominator và unknown | PARTIAL — existing conditional denominator verified | router + execution | `services/router/wind-model/src/routing/model_profile.rs:662`; `services/router/wind-model/tests/p3_2_profile_wiring.rs`; `checks/model-final.log` | Giữ actual ToolEmission denominator và nullable usage | No-tool không vào denominator; missing usage không thành zero | Không suy policy deny thành malformed arguments; live completeness chưa nghiệm thu |

**P3.1 chưa làm gì (đọc trước khi nhận việc):**

- **Không** đẩy attempt thành công vào `GatewayOutcome.attempts`. Contract của
  `wind-model` đã ghim ngược lại: *"the successful attempt is the outcome, not an
  attempt record"* (`services/router/wind-model/tests/provider_reliability.rs:438`),
  và `healthy_request_records_no_failed_attempts`
  (`provider_reliability.rs:1121-1140`) assert `outcome.attempts.is_empty()`.
  Làm vậy chỉ có thể bằng cách nới bốn assertion đó — không được.
- **Không** wire `ModelProfileTracker`. Nó thuộc deliverable của **P3.2**
  (`Capture success/failure, latency, tokens/cost ở call lifecycle`) chứ không
  phải P3.1; tính đến lần audit này `ModelProfileTracker::record` vẫn có **0**
  production call site, nên P3.2 vẫn là `NOT_VERIFIED`.
- **Chưa đo** storage overhead cho một attempt **dài hạn**: số 737 B/request đo
  trên request terminal với `payload_json = "{}"`. Một payload thật (system
  prompt, tool schema, transcript) lớn hơn nhiều, và `payload_json` nằm ở
  `router_requests` chứ không ở `router_attempts` — nên con số này **không**
  nên đọc là chi phí telemetry per-attempt. Nó là chi phí durable *request*.
- Raw event **mức `model_request`** (một request, gộp mọi retry qua
  `attempts_json`) chưa có bảng riêng. `router_requests.attempts_json` hiện là
  chỗ gom gần nhất; tách nó ra thành bảng raw event là câu hỏi P3.2/P3.3, vì nó
  kéo theo `model_revision`/task class/versions mà `router_attempts` không có.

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
| P5.1 Đo context cost | PARTIAL — bounded runtime measurement tap verified; chưa campaign | context + agent | `agent/context/wind-context/src/measurement/mod.rs`; `infrastructure/adapters/wind-adapters/src/agent/context_measurement.rs`; `runtime/wind-runtime/tests/p5_context_observability_wiring.rs`; `evidence/v2_execution/checks/opencode-context-final.log` | Đo observation proxy, refresh coverage, freshness và churn; expose snapshot; không đổi retrieval; giữ counts khi rate unavailable | 40 measurement + 14 adapter + 5 runtime + 2 collector unit tests pass; full wind-context xanh | Token là context estimate, không billing; latest-action log bỏ sót physical reads; refresh milliseconds/useful attribution/pack churn UNKNOWN; chưa A/B optimization |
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
| P7.1 Chạy cùng bộ task theo mode | PARTIAL — OpenCode arm + một live wiring smoke; campaign NOT_RUN | evaluation | `evaluation/bench/runner/opencode_runner.py`; `evaluation/datasets/parity-protocol-opencode-v2.json`; `evidence/v2_execution/opencode-source-qa-smoke.json` | Arm OpenCode read-only source workspace, host chấm; preregistration v2 giữ protocol gốc; actual model/attempt/billing UNKNOWN | 43 guard tests pass, 1 symlink skip; kernel live smoke solved | Source QA không chứng nhận coding parity hay runtime baseline; chưa đủ corpus/repeats/coverage |
| P7.2 Bóc sai khác | IMPLEMENTED + LOCAL REPORT CHECKS | evaluation | `evaluation/bench/parity.py`; `evidence/v2_execution/checks/opencode-parity-registration.log` | Primary model/tool/context/verification/harness/external/UNKNOWN; secondary overlap; collapse repeats theo task | Failure partition; external provider failure không biến model FAIL | 19 checks pass; structured CLI error/truncated turn không được chấm; live classification campaign chưa nghiệm thu |
| P7.3 Đo đánh đổi và uncertainty | PARTIAL — offline reporter, no equivalence campaign | evaluation | `evaluation/bench/parity.py`; `evaluation/bench/runner/check_parity.py`; `checks/parity-reconciled.log` | Wilson, paired McNemar, first-repeat distinct-task denominator; cost cần verified provider record | Paired delta, repeat disagreement, unknown ledger | McNemar không chứng minh equivalence; C budget chưa pin, cost-normalized score=null, không PARITY |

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
breaker/security/catalog/SQLite. Review lịch sử chỉ sửa tài liệu. Lượt thực thi 2026-10-05 mở rộng measurement/harness/CI; Phase 6 vẫn giữ ownership của USER.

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

- Baseline năng lực agent X chưa được nghiệm thu; physical request records đã
  đo trong các campaign Ling lỗi, không biến coverage thiếu thành model score.
- Production wiring/raw durability của model profile; full composite identity,
  tool emission denominator và rebuild từ raw events chưa acceptance-tested.
- Behavioral oracle source-QA đã đo 31/31 VALID local; coding repair grading,
  end-to-end holdout isolation và dataset coding đại diện vẫn chưa chứng nhận.
  Hosted CI benchmark được người dùng miễn chạy, không claim hosted pass.
- Cause S7/context probe, cause adapters failure và delegation join hiện tại
  chưa xác nhận; USER giữ ownership delegation.
- Snapshot P0 hiện tại đã reconcile với hash Rust/SQL và raw test log.
  Hosted sandbox CI được người dùng miễn chạy; workspace correctness chưa xanh.
- ADR-022 đã cập nhật sáu trường và CI waiver; full model campaign vẫn chưa nghiệm thu.
- Laya/Jev mapping, competitor model/settings và environment equivalence chưa
  verified. Không có evidence parity campaign ở review này.

Roadmap không hứa lịch Phase 1→7, không suy readiness từ số LOC hoặc deny đúng.
Kết quả review: **ROADMAP_READY_WITH_KNOWN_GAPS** — dùng để thực thi evidence →
experiment → measurement → decision → promotion; không phải production verdict.

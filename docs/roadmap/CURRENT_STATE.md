# CURRENT_STATE — WindAgent V2

<!-- P1-CURRENT:START -->
## P1 — lượt Ling hiện tại, 2026-10-06

Trạng thái **BLOCKED**, model `inclusionai/ling-3.1-flash` qua OpenRouter.
Baseline accepted: **False**, median score: `None`.
Phạm vi chỉ source identifier QA; Phase 1 tổng thể chưa hoàn tất dataset coding đại diện.
Behavioral preflight: 31/31 VALID;
đây là instrument evidence, không thay score của agent.
Campaign dùng 1 worker và yêu cầu ba repeat cùng identity;
raw/process receipt và refusal tại `evaluation/reports/p15/20261006T104904422050Z/p15-runtime-openrouter_inclusionai_ling-3.1-flash-summary.json`.
Lượt tám worker trước đó bị rate limit và được giữ riêng, không gộp vào phép đo này.
Provider diagnostic: `evidence/v2_execution/provider-p1-ling-after-rate-limit.json`.
Hosted CI **WAIVED_BY_USER**; P0 giữ CLOSED_WITH_USER_CI_WAIVER và 11 failure đã đo.
Tracking đầy đủ: `BASELINE.json.current_p1`, `evidence/v2_execution/p1/progress.json`.
<!-- P1-CURRENT:END -->
<!-- P0-CURRENT:START -->
## P0 — ground truth hiện tại, 2026-10-06

**Phép đo local đã hoàn tất; P0 CLOSED_WITH_USER_CI_WAIVER; hosted CI WAIVED_BY_USER.** SHA
`212cf93c22d588a702970daed296443d19867dec`, worktree dirty được giữ nguyên WIP. Hash Rust/migration
trước và sau lượt test khớp; snapshot ở `evidence/v2_execution/p0/initial-ground-truth.json`.
Các mục lịch sử bên dưới không mô tả checkout hiện tại.
Phạm vi hash là Rust và SQL; tài liệu, CI và Python tooling được cập nhật trong
lượt này. Không claim toàn bộ byte của worktree đã đóng băng hoặc đã commit.

- Quy mô: 314,406 LF physical lines,
  1085 file Rust trong mười vùng source/test;
  37 members, 20 capability.
- SQLite: 16 migration / 39 domain tables / 46 indexes,
  apply vào SQLite thật rồi đọc sqlite_master; không tính ledger schema_versions.
- Workspace: **2931 pass / 11 fail / 18 ignored**,
  294 header/result pairs; 257 binary
  được đối chiếu compiler-artifact, all-features bao gồm system-gates, no-fail-fast,
  test-threads=1. Exit 101; đây là phép đo đầy đủ, không phải acceptance xanh.
- `wind-adapters` là subset của cùng run: **364 pass /
  4 fail / 1 ignored**,
  39 targets; không cộng lại vào workspace.
- Primary partition: {'ENVIRONMENT': 0, 'CODE': 2, 'WIP': 0, 'UNKNOWN': 9}; mỗi failure có tên và dòng log trong
  `evidence/v2_execution/p0/workspace-summary.json`. UNKNOWN giữ nguyên uncertainty.
- P0.4: audit sáu subsystem có search scope, call path và giới hạn tại
  `evidence/v2_execution/p0/absence-review.json`; PARTIAL mô tả capability,
  không dùng zero symbol hits làm bằng chứng absence toàn repo.
- Sandbox host: **AVAILABLE**; CI classifier giữ fail-closed và upload
  log/JSON. Hosted CI **WAIVED_BY_USER**, chưa có artifact runner của patch này.
  Quyết định người dùng: `evidence/v2_execution/p0/user-decision.json`; không claim CI pass.

Tái sinh ba output: `python scripts/reconcile-p0-ground-truth.py` từ raw evidence;
chuỗi lệnh đo lại ở `BASELINE.json.current_p0.reproduce`. ADR-022 là governance;
log/JSON hỗ trợ không phải output canonical thứ tư. Không đổi kiến trúc hoặc P6.

| Check | Trạng thái | Exit | Log |
|---|---|---|---|
| `p0-bench-tier-guard` | FINISHED | 0 | `evidence\v2_execution\checks\p0-bench-tier-guard.log` |
| `p0-capability-coverage` | FINISHED | 0 | `evidence\v2_execution\checks\p0-capability-coverage.log` |
| `p0-catalog` | FINISHED | 0 | `evidence\v2_execution\checks\p0-catalog.log` |
| `p0-clippy` | FINISHED | 101 | `evidence\v2_execution\checks\p0-clippy.log` |
| `p0-dependency` | FINISHED | 0 | `evidence\v2_execution\checks\p0-dependency.log` |
| `p0-expected-targets` | FINISHED | 0 | `evidence\v2_execution\checks\p0-expected-targets.log` |
| `p0-format-before` | FINISHED | 1 | `evidence\v2_execution\checks\p0-format-before.log` |
| `p0-hosted-ci-access` | FINISHED | 0 | `evidence\v2_execution\checks\p0-hosted-ci-access.log` |
| `p0-metadata` | FINISHED | 0 | `evidence\v2_execution\checks\p0-metadata.log` |
| `p0-offline-smoke` | FINISHED | 0 | `evidence\v2_execution\checks\p0-offline-smoke.log` |
| `p0-opencode-runner-guard` | FINISHED | 0 | `evidence\v2_execution\checks\p0-opencode-runner-guard.log` |
| `p0-parallel-baseline-guard` | FINISHED | 0 | `evidence\v2_execution\checks\p0-parallel-baseline-guard.log` |
| `p0-parity-guard` | FINISHED | 0 | `evidence\v2_execution\checks\p0-parity-guard.log` |
| `p0-python-contracts` | LAUNCH_FAILED | 127 | `evidence\v2_execution\checks\p0-python-contracts.log` |
| `p0-python-host` | FINISHED | 0 | `evidence\v2_execution\checks\p0-python-host.log` |
| `p0-renderer` | FINISHED | 0 | `evidence\v2_execution\checks\p0-renderer.log` |
| `p0-roadmap-gate` | FINISHED | 0 | `evidence\v2_execution\checks\p0-roadmap-gate.log` |
| `p0-sandbox-classification` | FINISHED | 0 | `evidence\v2_execution\checks\p0-sandbox-classification.log` |
| `p0-sandbox-classifier-guard` | FINISHED | 0 | `evidence\v2_execution\checks\p0-sandbox-classifier-guard.log` |
| `p0-sandbox-host` | FINISHED | 0 | `evidence\v2_execution\checks\p0-sandbox-host.log` |
| `p0-schema-counts` | FINISHED | 0 | `evidence\v2_execution\checks\p0-schema-counts.log` |
| `p0-schema-drift` | FINISHED | 0 | `evidence\v2_execution\checks\p0-schema-drift.log` |
| `p0-summary-guard-final` | FINISHED | 0 | `evidence\v2_execution\checks\p0-summary-guard-final.log` |
| `p0-summary-guard` | FINISHED | 0 | `evidence\v2_execution\checks\p0-summary-guard.log` |
| `p0-workspace-all-features-host` | FINISHED | 101 | `evidence\v2_execution\checks\p0-workspace-all-features-host.log` |
<!-- P0-CURRENT:END -->
## Lượt tiếp tục 2026-10-06

Worker chỉ dùng OpenCode CLI `opencode/space-bunny-free`, root rà code và test.
SQLite hiện tại **16 migrations / 39 domain tables / 46 indexes**; snapshot/hash
ở `evidence/v2_execution/ground-truth.json`. Inventory ngày 2026-10-05 bên dưới
là lịch sử, không phải schema hiện tại. Worktree vẫn dirty.

P3.4 có optional caller provenance riêng khỏi provider request, durable trong
cùng raw attempt row; 7 persistence tests gồm reopen, upgrade 15→16, duplicate
PK và JSON sai pass. Caller production chưa truyền metadata; profile vẫn legacy.
P5 có bounded tap trên ContextCorePort thật: 40 measurement, 14 adapter,
5 runtime wiring và 2 collector unit tests pass. Failed mutation/hash thiếu giữ
uncertainty; cursor không giữ task description hay observation payload.
Token estimate chưa phải billing; chưa campaign tokens/solved-task hay A/B.

OpenCode source-QA runner có 43 guard pass / 1 symlink skip; 19 parity checks pass.
Một live kernel smoke solved, nhưng actual backend/physical attempts/verified
cost UNKNOWN. Không claim coding parity hay baseline WindAgent từ smoke này.
OpenRouter Space Bunny recheck vẫn HTTP 404; P1 baseline chưa được chấp nhận.
P2/P4/P5 optimization phụ thuộc baseline; P6 vẫn thuộc USER.
Lệnh, phạm vi và lỗi đã sửa nằm ở `evidence/v2_execution/execution-report.json`;
không cộng các lần chạy trùng/partial thành tổng workspace.

## Lượt thực thi 2026-10-05

SHA/worktree và phương pháp đo hiện tại: `evidence/v2_execution/ground-truth.json`.
Worktree **dirty**, gồm WIP có trước và patch của lượt này; không được đọc header
“đã sạch” của snapshot lịch sử bên dưới làm hiện trạng.

SQLite hiện có **15 migrations / 39 domain tables / 46 indexes**, đo bằng apply
SQL vào SQLite và query sqlite_master. `BASELINE.json.persistence` đã reconcile,
record 14/38/44 được giữ trong `historical_persistence`. Member=37, manifest=20;
LOC có hash từng file và phạm vi riêng, không so trực tiếp với count cũ gồm spikes.

Baseline năng lực agent **BLOCKED** vì OpenRouter model không có endpoint.
Schema/catalog/architecture và các test measurement/harness có log riêng;
full workspace, hosted CI, AUTO và parity chưa nghiệm thu.
Xem `evidence/v2_execution/execution-report.json` để phân biệt pass, fail, timeout
và NOT_RUN, không cộng những run partial vào một tổng workspace.

Lượt `runtime-system-final` hoàn tất với **305 pass / 33 fail** trong sandbox
mặc định. Log phân tách 26 lỗi có dấu hiệu môi trường (sandbox/FFmpeg) và
7 lỗi delegation chưa xác định nguyên nhân. Lượt `runtime-host-affected` chạy lại
8 target trên host Windows có **36 pass / 7 fail**; 7 fail vẫn thuộc delegation.
Hai lượt có test trùng nhau, không cộng thành tổng. FFmpeg còn thiếu; source và
gate Phase 6 được giữ nguyên. Runtime persistence facade có 4 test xanh, đối
chiếu observed/persisted/SQLite row count trong fixture đã ngừng ghi.

Dry-run P1.5 cuối (`checks/p15-openrouter-dry-frozen.log`) đã qua behavioral
oracle preflight và ghi identity pin cho profile OpenRouter, workers=8,
repeats=3. Đây là cấu hình của lần đo dự kiến, không phải 3 lần đo đã chạy:
provider calls=0, agent score chưa có, baseline chưa được chấp nhận. Endpoint
check lúc 23:52 giờ Việt Nam vẫn trả `endpoints=[]` và messages HTTP 404.

## Snapshot lịch sử (không phải checkout hiện tại)

**Đo tại:** `fd43bc0` (2026-10-03) · **Bổ sung:** `8de9241` (2026-10-04)
**Worktree:** **đã sạch** — 18 file sửa được chốt ở `8de9241` (P0.9). Số dưới đây
mô tả trạng thái đã commit, không phải worktree bẩn.

Số máy đọc ở [`BASELINE.json`](BASELINE.json). Tài liệu này giải thích ý nghĩa.

---

## 1. Phải đọc trước: hai con số đã bị đính chính

Một đánh giá trước đó của chính roadmap này báo **40 bảng SQLite** và **294k dòng**.
Cả hai **sai**:

| Sai | Đúng | Vì sao |
|---|---|---|
| 40 bảng SQLite, 48 index | **38 bảng domain + 44 index** | Đếm số lệnh `CREATE` thay vì số *tên* đã tạo. `0010_control_execution_waiting_approval.sql` dựng lại `control_executions` (`:1` RENAME, `:3` CREATE TABLE, `:47` DROP TABLE) nên bảng đó và 3 index của nó đều bị viết hai lần — ở `0007` và ở `0010`; regex lỏng hơn còn khớp luôn comment mô tả ở `0011_delegation_writer.sql:12`. `IF NOT EXISTS` xuất hiện **0 lần** trong `migrations/sqlite/*.sql`, nên lý do cũ mô tả một chuỗi không tồn tại |
| 294.036 dòng | **305.036 dòng `.rs`** | Bỏ sót `spikes/` và `tests/` khi cộng |

Nguyên nhân chung: **đếm mà không ghi phương pháp.** Từ giờ, mọi con số trong roadmap
này phải kèm method. `docs/audit/correction-log.md` đã ghi 9 lần rút lại tuyên bố
sai với cùng mẫu này — đây là lần thứ 10 nếu không siết.

`schema_versions` do migration runner quản lý riêng
([`migration.rs:128`](../../infrastructure/platform/wind-platform/src/database/migration.rs#L128)),
không tính vào 38 bảng domain.

---

## 2. Quy mô

| Chỉ số | Giá trị |
|---|---|
| Dòng Rust (physical) | **305.036** |
| Workspace member | **37** |
| `CAPABILITY.toml` | **20** |
| Architecture test target | **8** |
| System test file `.rs` | **42** (30 cần feature `system-gates`) |
| Spike crate (workspace riêng) | 6 |

Phân bố theo owner lớn nhất (`src/` production):

| Crate | LOC | Ghi chú |
|---|---|---|
| `wind-adapters` | 28.404 | Tự khai là "LEGACY god-package" ([`ARCHITECTURE.md:47`](../../ARCHITECTURE.md#L47)) |
| `wind-runtime` | 24.105 | Composition root + facade + control plane |
| `wind-agent` | 21.822 | Kernel, verification, delegation |
| `wind-platform` | 12.155 | Windows process, Job Object, database |
| `wind-model` | 10.264 | Gateway + routing |
| `wind-context` | 8.538 | Planner + pack + working set |
| `wind-security` | 5.634 | Policy + approval + audit chain |
| `wind-code-intelligence` | 2.300 | Tree-sitter index |
| `wind-evaluation` | 1.751 | **Chưa có production caller** |

---

## 3. Ground truth: **ĐÃ THÀNH LẬP ĐẦY ĐỦ — 38/38 crate**

Đây là phần quan trọng nhất, và là lý do Phase 0 tồn tại.

| Run | Exit | Pass | Fail | Phạm vi | Hoàn tất? |
|---|---|---|---|---|---|
| `rust_test` (`--all-features`) | 101 | 211 | 5 | **chỉ `wind-adapters`** | **Không** — fail-fast, dừng ở target 17/… |
| `rust_remaining` (`--no-fail-fast`) | 124 | 2.452 | 57 | 37 crate, trừ `wind-adapters` | **Có** |
| `wind_adapters_full` (P0.7) | 101 | 317 | 1 | `wind-adapters`, 35 target | **Có** |

> **`rust_test` không được cộng vào.** 211/5 là lần chạy fail-fast dừng giữa
> chừng, không phải số của toàn crate. Cộng vào sẽ ra một con số trông đầy đủ
> nhưng là giả.

**Đính chính.** Bản nháp đầu của tài liệu này nói `rust_remaining` "bị kill ở mốc
1799s" và "3 target chưa từng chạy xong". **Cả hai sai:**

```text
Running   : 212
Doc-tests : 37          212 + 37 = 249
test result: 249        khớp chính xác, không thiếu target nào
```

`p21_closed_loop`, `wp06_recording`, `wp07_course_pilot` đều có `test result:`
đầy đủ. Exit 124 là timeout của runner, và `error: 21 targets failed:` nằm
**trước** dòng `AUDIT_RUNNER_ERROR` — cargo đã in xong bản tổng kết rồi mới bị
giết, không phải test bị cắt.

Vậy **2.452 pass / 57 fail là số đầy đủ** cho 37 crate. Phân loại 57 fail ở
[`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md): **48 environment / 1 code / 7 WIP / 1 UNKNOWN** theo partition
được audit; 7 WIP không được đếm thêm vào environment. Một lỗi code được ghi là (`chat.rs` 1.022 LOC vượt ngưỡng, chưa khai trong
`architecture-debt.toml`). Thêm fail AppContainer của `wind-adapters` (cùng lớp
S6) thì 58 fail lịch sử có partition **49 environment / 1 code / 7 WIP / 1 UNKNOWN**;
không gộp WIP hoặc UNKNOWN thành lỗi môi trường.

**Còn thiếu — ĐÃ ĐÓNG 2026-10-03.** `wind-adapters` (28.404 LOC, crate lớn nhất)
đã có **lần chạy hoàn tất đầu tiên**:

```text
cargo test -p wind-adapters --locked --all-features --no-fail-fast -- --test-threads=1
→ 35 dòng "test result:" = 34 test binary + Doc-tests
→ 317 pass / 1 fail / 1 ignored          exit 101
```

Fail duy nhất: `appcontainer_token_has_no_network_capability_sids`
([infrastructure/adapters/wind-adapters/tests/windows_sandbox.rs:139](../../infrastructure/adapters/wind-adapters/tests/windows_sandbox.rs#L139)).
`whoami` trong AppContainer trả `Some(-1073741502)` = `0xC0000142` =
`STATUS_DLL_INIT_FAILED` thay vì `Some(0)`. **Môi trường, không phải logic**;
đúng mẫu 56/57 đã ghi ở `FAILURE_TAXONOMY.md`. Run cũ dừng ở target 17 với 5
fail `database is locked` là hiện tượng tranh build-lock khi chạy song song, đã
hết khi chạy tuần tự.

> **Đính chính attribution — đo lại 2026-10-04.** Bản sửa trước của dòng này
> ghi *"profile AppContainer không provision được trên máy này"*. **Đó sai**, và
> phải sửa vì nó dẫn tới kết luận sai về phạm vi lỗi.
>
> **AppContainer hoạt động.** 5/6 test cùng binary, cùng policy AppContainer,
> đều xanh — gồm `appcontainer_denies_network_egress`, chạy `curl.exe` **bên
> trong** container và đọc đúng kết quả bị chặn. Nếu profile thật sự không
> provision được thì `curl.exe` cũng không chạy được trong container. Cái hỏng
> là **loader của một executable cụ thể** (`whoami.exe`), không phải container.
>
> **Còn "tất định" thì KHÔNG đúng — và đây là chỗ tôi đã ghi sai một lần.**
> Đo **48 lần gọi liên tiếp đều đỏ** trong một khoảng, nên rất dễ kết luận "không
> phải flake". **Bằng chứng trong repo phủ nhận kết luận đó:**
> [`evidence/recheck/run1/WA06-CODEINTEL-01.json`](../../evidence/recheck/run1/WA06-CODEINTEL-01.json)
> và
> [`run3/…`](../../evidence/recheck/run3/WA06-CODEINTEL-01.json) ghi
> `windows_sandbox` **`PASS`, 6 passed / 0 failed, exit 0** — trên **cùng một
> binary** `windows_sandbox-3832ae175684cc8a.exe`, lúc 13:46 và 14:20. Ba run của
> tôi lúc 14:32–15:03 đều đỏ. Cùng binary, cùng máy, khác kết quả ⇒ **phụ thuộc
> trạng thái**, và ta **không** xác định được biến nào quyết định.
>
> Vì vậy giữ "môi trường" là đúng, nhưng **không được** ghi "tất định", và cũng
> **không được** ghi "từng xanh dưới 0.1s" — con số thật trong evidence là
> **0.92 s và 1.95 s**, không phải dưới 0.1 s.
>
> **Cập nhật 2026-10-04 (sau đợt verify): biến quyết định ĐÃ tìm ra — nó là
> `PATH` mà tiến trình test kế thừa.** Trên **cùng một binary**
> `windows_sandbox-3832ae175684cc8a.exe`, không rebuild, không đổi code:
>
> | Cách gọi | `where/which whoami` trỏ tới | Kết quả |
> |---|---|---|
> | Git Bash (PATH mặc định) | `C:\Program Files\Git\usr\bin\whoami.exe` | `FAILED. 5 passed; 1 failed` |
> | PowerShell | `C:\Windows\System32\whoami.exe` | `ok. 6 passed; 0 failed`, exit 0 |
> | Git Bash, ép `/c/Windows/System32` lên đầu PATH | `C:\Windows\System32\whoami.exe` | `ok. 6 passed; 0 failed` |
>
> Dòng thứ ba là **đối chứng**: cùng shell, không rebuild, chỉ đổi thứ tự PATH →
> đỏ thành xanh. Nên nó **không phải trạng thái hệ thống** mà là *shell đã gọi
> `cargo`*.
>
> **Cơ chế.** Test gọi `whoami` trần qua `cmd.exe /C`
> ([`windows_sandbox.rs:137`](../../infrastructure/adapters/wind-adapters/tests/windows_sandbox.rs#L137),
> helper tại `:30-34`), nên `cmd.exe` resolve theo `PATH`. Mà
> [`sanitized_environment`](../../infrastructure/platform/wind-platform/src/process/env.rs#L11-L13)
> chép **nguyên văn** `PATH` của tiến trình cha. Bản `whoami.exe` của Git for
> Windows là bản MSYS2: nó chứa chuỗi `msys-2.0.dll` + `msys-intl-8.dll`, hai DLL
> nằm trong chính `Git\usr\bin` — **ngoài** bề mặt đọc mà AppContainer được cấp
> (`read_roots` rỗng, test truyền `Vec::new()` tại `:136`). Loader không map
> được → `0xC0000142` = `STATUS_DLL_INIT_FAILED`, đúng mã lỗi loader.
> Bản `System32\whoami.exe` không chứa hai chuỗi đó.
>
> **Đã sửa 2026-10-04.** Test giờ gọi `%SystemRoot%\System32\whoami.exe` bằng
> **đường dẫn tuyệt đối**, và **spawn thẳng** thay vì đi qua `cmd.exe /C` — vì
> launcher escape mỗi arg theo luật `CommandLineToArgvW` mà `cmd.exe` không dùng,
> nên dấu nháy trong script tới nơi thành `\"...\"`. **Assertion không bị nới**:
> vẫn kiểm token không mang SID `S-1-15-3-`, chỉ cách gọi chương trình thay đổi.
> Test nay **6/6 xanh trên cùng binary từ cả Git Bash lẫn PowerShell**.
>
> **Hệ quả đối với số đã chốt — và cách nó đã được gỡ, đo 2026-10-04.** Ba run
> `evidence/bench_phase1/` cũ đều được gọi từ Git Bash, nên `X = 32/33` đo **cả**
> độ xanh của suite **và** shell đã gọi nó.
>
> **Đã đo lại sau khi vá, trên binary đã rebuild — ba run, cả ba đều `1.0`:**
>
> | Artifact | Shell / PATH | score | coverage | binaries |
> |---|---|---|---|---|
> | [`ps_run8_postfix.json`](../../evidence/bench_phase1/ps_run8_postfix.json) | PowerShell | 1.0 | 1.0/33 | 34 |
> | [`bash_run5_postfix.json`](../../evidence/bench_phase1/bash_run5_postfix.json) | Git Bash, PATH mặc định | 1.0 | 1.0/33 | 34 |
> | [`bash_run3_system32forced.json`](../../evidence/bench_phase1/bash_run3_system32forced.json) | Git Bash, **ép** `/c/Windows/System32` lên đầu PATH | 1.0 | 1.0/33 | 34 |
>
> Cả ba: `task_errors = 0`, `selfcheck_problems: []`, `exit 0`, cùng
> `task_set_digest:008e873c…`. Hai run đầu cùng harness `sha256:e9410079…` và
> [`check_run_agreement.py`](../../evaluation/bench/runner/check_run_agreement.py)
> chấp nhận 11/11 (`EXIT=0`); run thứ ba chạy harness **cũ hơn** nên không được
> trộn vào — guard **từ chối** nó, đúng như phải vậy.
>
> Nghĩa là **phụ thuộc shell đã bị xoá tận gốc, không phải chọn lọc môi trường**:
> trước khi vá, Git Bash đỏ và PowerShell xanh trên *cùng một suite*; sau khi vá,
> cả ba dòng — kể cả dòng ép PATH — đều xanh trên *cùng những binary*. Test không
> còn được bỏ qua — nó được sửa cho chạy đúng ở mọi nơi, và assertion giữ nguyên.
>
> **Dòng đối chứng ép PATH đã có artifact, và nó không chứng minh điều tôi muốn.**
> Tôi ghi dòng này vào bảng trên với kỳ vọng nó sẽ chứng minh "chỉ cần ép
> `System32` lên đầu PATH là xanh" — tức biến tương quan thành nhân quả. Nó
> **không** làm vậy: sau khi vá thì `1.0` là kết quả **bất biến với PATH**, nên
> dòng ép và dòng mặc định không phân biệt được nhau. Giá trị thật của nó là
> **phủ định**: nó loại bỏ giả thuyết "vá xong rồi chỉ cần cứu PATH là được".
> Muốn có một dòng đối chứng *phân biệt được* thì phải đo lại trên code **trước**
> khi vá, không phải sau — thứ tự đo sai thì dòng đối chứng vô nghĩa.
>
> Cơ chế đã được kiểm chứng trực tiếp, không suy đoán:
> `grep -ac "msys-2.0.dll"` → `Git\usr\bin\whoami.exe` (33 887 byte) có **1**,
> `System32\whoami.exe` (98 304 byte) có **0**.
> Chi tiết: [`evaluation/bench/RUNNER.md`](../../evaluation/bench/RUNNER.md) §6.1.

> **`X = 1.0` này KHÔNG phải số của mục tiêu ">80%", và tôi cần nói rõ.**
> `agent.score_kind = local_deterministic_pass_rate`, `is_model_measurement: false`
> — nó là **tỉ lệ pass cục bộ, tất định**, đo bằng cách chạy 34 test binary có
> sẵn. Nó **không** có model nào trong đường đi. Con số ≥80% mà yêu cầu nhắc tới
> xuất hiện ở [`docs/operations/mvp-acceptance.md:221`](../../docs/operations/mvp-acceptance.md#L221)
> cho một bộ **20 task khác**, và **không** có trong `WIND_AGENT_V2.md`. Đo cái đó
> cần gọi provider — hiện bị chặn.
>
> **Verify đối kháng tìm ra 2 lỗ hổng thật trong chính bộ chống gian lận, cả hai
> đã đóng và đều có bằng chứng mutation.** Ghi ra đây vì cả hai đều là lỗi của
> *tôi*, và cả hai đều cho kết quả xanh giả:
>
> 1. **`binaries` có trong file evidence nhưng không có trong verdict stdout.**
>    Harness chỉ đọc stdout (`evaluation/bench/run_bench.py:2157`), nên `agent.binaries` ra
>    **rỗng** trong artifact — một run chấm điểm mà không nói nó đã chạy cái gì.
>    Vá: đưa `"binaries"` vào dict verdict. Bằng chứng nó **có tải trọng thật**:
>    sửa `binaries[0].size = 1` làm `check_run_agreement` **từ chối** (`EXIT=1`)
>    dù score, tập task đỏ và `harness.sha256` vẫn khớp tuyệt đối.
> 2. **`depfile_sources` có *hai* nhánh trả `None`** — `except OSError` và
>    `return sources or None`. Assertion cũ chỉ ghim nhánh thứ nhất; đổi nhánh thứ
>    hai thành `return sources` thì **cả suite vẫn xanh**. Nay đã thêm case ghim
>    nhánh thứ hai (depfile đọc được nhưng không chứa nguồn nào của crate ta).
>
> **Đây là giới hạn thật, không phải hạ tầng:** file guard
> [`check_target_discovery.py`](../../evaluation/bench/runner/check_target_discovery.py)
> **chưa được commit** (`??` trong `git status`). Nên `git diff` im lặng — không
> phải vì sạch, mà vì **không có baseline nào để diff**.

**Cảnh báo khi dùng con số "toàn workspace".** `2.452 + 317 = 2.769 pass` và
`57 + 1 = 58 fail` là **phép cộng của hai lần chạy riêng biệt** (37 crate một
lần, `wind-adapters` một lần), ở hai thời điểm khác nhau và có thể khác feature
flag. Đây **không phải** một run thống nhất. Chỉ nên dùng như hai con số riêng.

Benchmark harness đã dựng ở [`evaluation/bench/`](../../evaluation/bench/) với
baseline thật (6 task, oracle 42/42 check); xem [`evaluation/bench/README.md`](../../evaluation/bench/README.md).

---

## 4. Cái đã có, thật, và đã wired

Cần nói rõ để không viết lại cái đang chạy. Tất cả dưới đây tôi đã tự mở đọc.

### 4.1. Completion policy fail-closed — đây là tài sản lớn nhất

[`complete.rs:228-240`](../../agent/wind-agent/src/execution/execution_loop/complete.rs#L228-L240):

> G04-12: turn có side-effect mà không có verification plan → **FAILED, không bao giờ COMPLETED**.

Và [`complete.rs:126-152`](../../agent/wind-agent/src/execution/execution_loop/complete.rs#L126-L152)
phân biệt `Inconclusive` (check *không chạy* — bị deny, chờ approval, unrunnable)
khỏi `Fail` (check chạy và fail). Check không chạy không được báo thành fail, vì
điều đó đẩy model đi sửa thứ không hỏng.

Đây đúng là tinh thần mà roadmap cũ §13 mô tả — **chỉ là nó đã có sẵn.**

### 4.2. Mutation gate chặn stale evidence, trả lỗi cho model

[`tool_step.rs:197-213`](../../agent/wind-agent/src/execution/tool_step.rs#L197-L213):
mutation thiếu `GateRequirement::FreshHash` bị chặn với `MUTATION_GATE_BLOCKED` +
`guidance` — **không silent suppress**, model biết phải làm gì để gỡ.

### 4.3. Persistence

14 migration, 38 bảng, 44 index, WAL + `foreign_keys=ON`
([`connection.rs:51`](../../infrastructure/platform/wind-platform/src/database/connection.rs#L51)),
append-only event store. **Đây là primary store. Không có lý do kỹ thuật để tháo.**

### 4.4. Delegation budget cap — đã enforce, không chỉ config

`max_children_per_parent: 8` ([`runtime/wind-runtime/src/delegation/plan.rs:131`](../../runtime/wind-runtime/src/delegation/plan.rs#L131)),
kiểm thật tại [`runtime/wind-runtime/src/delegation/runtime.rs:507-515`](../../runtime/wind-runtime/src/delegation/runtime.rs#L507-L515)
→ trả `ChildrenBudgetExceeded`. 30 file, 8.058 LOC.

### 4.5. Context engine đã cắm vào bootstrap

[`runtime_builder.rs:244-289`](../../runtime/wind-runtime/src/composition/runtime_builder.rs#L244-L289)
mở index lúc startup, chỉ full-scan khi index rỗng, rồi tạo planner.
28 builtin tool, trong đó 8 symbol tool.

---

## 5. Ba khoảng trống — đây mới là WindAgent V2

Tôi grep trực tiếp, không dựa vào tóm tắt:

| Cần cho roadmap | Pattern | Kết quả |
|---|---|---|
| Decision Engine | `DecisionEngine\|decision_engine` | **0 hit** toàn repo `*.rs` |
| Model telemetry | `latency_ema\|error_rate_ema\|invalid_tool_arg_rate` | **0 hit** |
| Verification ladder | `ladder` (không phân biệt hoa thường) | **0 hit** |
| Benchmark suite | `MicroBench\|WindBench\|swe_bench\|terminal_bench` | **0 hit** |

Bổ sung:

- `reasoning_effort` chỉ là **passthrough validation**
  ([`services/router/wind-model/src/domain/request.rs:31`](../../services/router/wind-model/src/domain/request.rs#L31)) —
  reject nếu không thuộc `minimal|low|medium|high`, không có logic *chọn* effort.
- Health là **circuit breaker theo counter**, không có smoothing
  ([`services/router/wind-model/src/routing/health.rs:83-100`](../../services/router/wind-model/src/routing/health.rs#L83-L100)).
- `evaluation/tasks/` có 6 `task.toml` + 6 `oracle.json` nhưng **không loader nào đọc**
  (grep `task.toml|read_to_string` trong `evaluation/` → 0 hit).
- CI **không có job bench/eval nào** (grep `bench|eval` trong `ci.yml` → 0 hit).

**Kết luận:** tầng quyết định và tầng đo lường không tồn tại. Tầng runtime integrity
thì có và đang chạy.

---

## 6. Đệm tài nguyên: code chạy mà không ai gọi tới

### 6.1. Tám crate "REAL DEBT" — 19.296 LOC không có production caller

Đã ghi trong `[[wiring_debt]]`, gate bằng [`tests/architecture/wiring.rs`](../../tests/architecture/wiring.rs):

`unreal` 4.428 · `unity` 3.963 · `resolve` 3.554 · `research` 2.191 ·
`browser` 1.631 · `desktop` 1.621 · `vscode` 1.396 · `mcp` 512

`[[wiring_debt]]` còn 5 entry không phải debt thật: 3 entry point
(`wind-supervisor`, `wind-desktop-app`, `wind-host`), 2 dev-only
(`wind-fixtures`, `wind-architecture-tests`).

### 6.2. Ba capability có đủ giấy tờ, không có call site trên turn path

| Crate | LOC | Tình trạng |
|---|---|---|
| `wind-memory` | 3.022 | `retrieve()` — 0 production call site |
| `wind-skills` | 2.616 | Chỉ dùng `manifest::*` để sinh candidate, không gọi registry/resolver |
| `wind-evaluation` | 1.751 | Chỉ được gọi từ module `evolution/` |

Cả ba đều có README, ARCHITECTURE, `CAPABILITY.toml`, system gate test. Loại ảo
giác này nguy hiểm hơn path hỏng, vì gate không bắt được — nó nằm trong `//!`
comment chứ không phải file `.md` có route.

### 6.3. God-package

`wind-adapters` 28.404 LOC, 9 module con. Đây là **vấn đề thật** — nhưng cách xử
lý là tách dần qua `file_size.rs` (ngưỡng 1000 LOC, 5 entry trong
`architecture-debt.toml`), **không phải** dựng lại cây từ gốc.

---

## 7. Bốn điểm lệch doc-vs-code đã biết

Những cái này **không** liên quan roadmap, nhưng chúng làm giảm độ tin cậy của
mọi con số nếu không nói ra. Cả bốn đã được sửa trong tài liệu; bảng giữ lại làm
vết audit:

| Doc nói | Thực tế | Đã sửa ở |
|---|---|---|
| "7 architecture gate" ([`README.md:7`](../../README.md#L7)) | **8** — thêm `wiring` | `README.md`, `ARCHITECTURE.md`, `tests/README.md`, `tests/architecture/README.md`, `cây_thư_mục.md` |
| `production.rs` "1130 LOC" | `baseline_loc = 1250`, đo thật **1143** | `ARCHITECTURE.md`, `docs/13-dependency-model.md` |
| "6 `[[file_size_debt]]`" | **5** | `ARCHITECTURE.md`, `docs/13-dependency-model.md`, `docs/architecture/ai-navigation.md`, `cây_thư_mục.md` |
| `remove_by_phase` là "deadline duy nhất được machine-check" | **Không test nào enforce deadline.** Schema chỉ validate là chuỗi `P00`–`P15` | `ARCHITECTURE.md`, `tests/architecture/README.md`, `docs/13-dependency-model.md`, `docs/architecture/ai-navigation.md` |

Điểm cuối đáng chú ý: cả 18 entry đều ghi `"P15"`, và **không có gì fail khi
một phase trôi qua** — allowlist này thực ra vô hạn về mặt cơ chế.

Một đính chính so với bản ghi trước: câu "P15 không tồn tại" là **sai**. P15 là
phase có thật — `agent/wind-agent/ARCHITECTURE.md:16` mô tả P15 duplicate
suppression / loop detection, và
`agent/wind-agent/src/execution/duplicate_calls.rs` +
`agent/wind-agent/src/termination/loop_detector.rs` tồn tại. Schema cũng chấp
nhận `P15` hợp lệ (`apps/cli/src/deps/debt.rs:189`, `number <= 15`). Vấn đề
không phải P15 giả, mà là **không có cơ chế nào fail khi deadline trôi qua**.

---

## 8. Câu hỏi Phase 0 phải trả lời trước khi viết code

1. 83 file đang sửa là gì, giữ hay bỏ? (`git diff --stat` hiện là 241 dòng thêm,
   1.517 dòng xoá — phần lớn là `static_catalog.rs` −521 dòng.)
2. `wind-adapters` chạy trọn bao lâu? Run `--no-fail-fast` cho **riêng crate này**.
   33 file `tests/*.rs`, chưa có lần chạy nào hoàn tất.
3. ~~57 fail là thật hay flake?~~ → **Đã trả lời** trong
   [`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md): 56 môi trường, 1 code thật.
   Còn mở: `phase_d_context_economics_probe` (log không in lý do) và
   `delegation_join_production` (WIP của người dùng).
4. `wind-adapters` tách theo trục nào: `persistence`? `intelligence`? `tools`?
5. Sandbox trong CI: cài AppContainer profile, tách job, hay bỏ fail-closed?
   Ba lựa chọn, đánh đổi khác nhau — xem `FAILURE_TAXONOMY.md` §4.2.

Không có câu trả lời nào trong những câu này mà bắt đầu viết Decision Engine là
hợp lý.

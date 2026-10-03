# CURRENT_STATE — WindAgent V2, đo tại `fd43bc0`

**Ngày đo:** 2026-10-03 · **Nhánh:** `integration/p00-baseline`
**Worktree:** **KHÔNG sạch** — 83 file thay đổi. Mọi số dưới đây mô tả *worktree*
lúc đo, không phải một trạng thái đã commit. Phải đo lại sau khi resolve cây.

Số máy đọc ở [`BASELINE.json`](BASELINE.json). Tài liệu này giải thích ý nghĩa.

---

## 1. Phải đọc trước: hai con số đã bị đính chính

Một đánh giá trước đó của chính roadmap này báo **40 bảng SQLite** và **294k dòng**.
Cả hai **sai**:

| Sai | Đúng | Vì sao |
|---|---|---|
| 40 bảng SQLite | **38 bảng domain + 48 index** | Đếm trùm `CREATE TABLE IF NOT EXISTS` |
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
| Workspace member | **38** |
| `CAPABILITY.toml` | **20** |
| Architecture test target | **8** |
| System test file `.rs` | **42** (30 cần feature `system-gates`) |
| Spike crate (workspace riêng) | 6 |

Phân bố theo owner lớn nhất (`src/` production):

| Crate | LOC | Ghi chú |
|---|---|---|
| `wind-adapters` | 28.404 | Tự khai là "LEGACY god-package" ([`ARCHITECTURE.md:51`](../../ARCHITECTURE.md#L51)) |
| `wind-runtime` | 24.105 | Composition root + facade + control plane |
| `wind-agent` | 21.822 | Kernel, verification, delegation |
| `wind-platform` | 12.155 | Windows process, Job Object, database |
| `wind-model` | 10.264 | Gateway + routing |
| `wind-context` | 8.538 | Planner + pack + working set |
| `wind-security` | 5.634 | Policy + approval + audit chain |
| `wind-code-intelligence` | 2.300 | Tree-sitter index |
| `wind-evaluation` | 1.751 | **Chưa có production caller** |

---

## 3. Ground truth: **MỘT PHẦN ĐÃ THÀNH LẬP**

Đây là phần quan trọng nhất, và là lý do Phase 0 tồn tại.

| Run | Exit | Pass | Fail | Phạm vi | Hoàn tất? |
|---|---|---|---|---|---|
| `rust_test` (`--all-features`) | 101 | 211 | 5 | **chỉ `wind-adapters`** | **Không** — fail-fast, dừng ở target 17/… |
| `rust_remaining` (`--no-fail-fast`) | 124 | 2.452 | 57 | 37 crate, trừ `wind-adapters` | **Có** |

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
[`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md): **56 truy được về môi trường**, chỉ
**1 là lỗi code thật** (`chat.rs` 1.022 LOC vượt ngưỡng, chưa khai trong
`architecture-debt.toml`).

**Còn thiếu:** `wind-adapters` — 28.404 LOC, crate lớn nhất — **chưa có lần chạy
nào hoàn tất.** Run thứ nhất dừng ở target thứ 17 với 5 fail `database is locked`
(ở `wind-adapters/tests/p21_closed_loop.rs`, khác file cùng tên trong
`wind-runtime`). Run thứ hai `--exclude` hẳn nó đi.

**Hệ quả:** chưa có số `X` cho *toàn workspace*. Đây là lý do Phase 1 dựng
benchmark harness **trước** khi đụng Decision Engine.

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

14 migration, 38 bảng, 48 index, WAL + `foreign_keys=ON`
([`connection.rs:51`](../../infrastructure/platform/wind-platform/src/database/connection.rs#L51)),
append-only event store. **Đây là primary store. Không có lý do kỹ thuật để tháo.**

### 4.4. Delegation budget cap — đã enforce, không chỉ config

`max_children_per_parent: 8` ([`plan.rs:131`](../../runtime/wind-runtime/src/delegation/plan.rs#L131)),
kiểm thật tại [`runtime.rs:507-515`](../../runtime/wind-runtime/src/delegation/runtime.rs#L507-L515)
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
  ([`request.rs:31`](../../services/router/wind-model/src/domain/request.rs#L31)) —
  reject nếu không thuộc `minimal|low|medium|high`, không có logic *chọn* effort.
- Health là **circuit breaker theo counter**, không có smoothing
  ([`health.rs:83-100`](../../services/router/wind-model/src/routing/health.rs#L83-L100)).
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
mọi con số nếu không nói ra:

| Doc nói | Thực tế |
|---|---|
| "7 architecture gate" ([`README.md:7`](../../README.md#L7)) | **8** — thêm `wiring`. Ba file doc không nhắc `wiring.rs` |
| `production.rs` "1130 LOC" | `baseline_loc = 1250`, đo thật **1143** |
| "6 `[[file_size_debt]]`" | **5** |
| `remove_by_phase` là "deadline duy nhất được machine-check" | **Không test nào enforce deadline.** Schema chỉ validate là `Option<String>` |

Điểm cuối đáng chú ý: cả 18 entry đều ghi `"P15"`, nhưng P15 không tồn tại và
không có gì fail khi nó trôi qua. Allowlist này **thực ra vô hạn**.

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
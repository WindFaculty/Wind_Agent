# WIND_AGENT_V2 — Lộ trình brownfield

> **Nguồn sự thật:** file Markdown này. File HTML là **sản phẩm sinh ra**
> (`python scripts/render-v2-roadmap.py`), không sửa tay. Sửa HTML mà không
> sửa file này thì thay đổi bị mất khi regenerate.
>
> **Đo tại:** `fd43bc0` (2026-10-03) · **P0 đóng tại `8de9241`** (2026-10-04)
> **Ground truth:** [`CURRENT_STATE.md`](CURRENT_STATE.md) ·
> [`BASELINE.json`](BASELINE.json) · [`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md)
> **Quyết định kiến trúc:** [`ADR-022`](../adr/ADR-022-roadmap-v2-back-into-tracking.md)

---

## North Star

> **Việc đầu tiên không phải xây Decision Engine. Việc đầu tiên là có
> benchmark baseline.**

WindAgent có 305.036 dòng Rust, 37 crate, 20 capability — và **không có một số
"ứng dụng này giải được mấy trên mấy" đáng tin**. Ground truth hiện đã đầy đủ
**38/38 crate**: 2.769 xanh / 58 đỏ, trong đó 57 fail truy được về môi trường và
chỉ **một** là lỗi code thật.

Nghĩa là: tầng quyết định và tầng đo lường đều chưa tồn tại, **nhưng tầng đo
lường phải đi trước tầng quyết định**. Xây Decision Engine mà không có mẫu số
để so là xây không có tiêu chuẩn nghiệm thu.

Cách phát biểu đúng về hiện trạng, và cách phát biểu sai:

| Nên nói | Không nên nói |
|---|---|
| "Nhiều cơ chế fail-closed **đã được wired**; đường production chưa được **chứng nhận**." | "Runtime integrity đã wired production." |
| "2.769 test xanh / 58 đỏ trên **38/38 crate** — đã đo đủ." | "Workspace xanh." |
| "25 fail là cờ fail-closed **đang hoạt động đúng**." | "25 test sandbox fail." |

Vì sao phải nói vậy: 25 fail đó đến từ
[`policy/engine.rs:77-94`](../../runtime/security/wind-security/src/policy/engine.rs#L77-L94)
với `hard_deny_sandbox_unavailable = true`
([`config/policy.toml:10`](../../config/policy.toml#L10)). Host không bảo đảm
được AppContainer thì không chạy. Đó là hệ thống bảo mật **đang làm việc**. Gọi
nó là "test fail" là đảo ngược ý nghĩa.

---

## Nguyên tắc bất di bất dịch

1. **Không dựng lại cái đang chạy.** Chế độ mặc định là PRESERVE.
2. **Mọi tuyên bố phải có `file:line` đã mở đọc** — hoặc có số kèm phương pháp đo.
   `docs/audit/correction-log.md` đã ghi 9 lần rút lại tuyên bố sai. Roadmap này
   tự nó đã phát sinh thêm 3 lần nữa trong lúc soạn; tất cả đã ghi ở
   `BASELINE.json.known_correction`.
3. **Fail-closed là hành vi đúng.** Đừng tắt cờ deny để test xanh.
4. **Không có số phần trăm "đúng".** Không mẫu số thì không có tỷ lệ.
5. **Benchmark trước, tối ưu sau.** Không tối ưu cái chưa đo.

---

## 1. Bản đồ hiện trạng: PRESERVE / EXTEND / NEW / RESTORE

13 hệ thống. Ba quyết định tách bạch:

- **NEW** = chưa tồn tại, phải viết mới (3 hệ thống).
- **RESTORE** = đã bị xoá, có bằng chứng nó từng chạy được (1).
- **PRESERVE/EXTEND** = đang chạy, giữ và làm đủ hơn (9).

| # | Hệ thống | Quyết định | Cơ sở |
|---|---|---|---|
| 1 | Persistence (SQLite) | **PRESERVE** | 14 migration, 38 bảng, WAL + FK, append-only. Đã là primary store. **Không có lý do kỹ thuật để tháo** |
| 2 | Capability system | **PRESERVE** | 20 `CAPABILITY.toml` → catalog sinh tự động → CI drift gate. Decision Engine phải **dùng** catalog, không tạo registry thứ hai |
| 3 | Architecture gates | **PRESERVE** | 8 test target, 18 debt entry, shrink-only |
| 4 | Policy / security | **PRESERVE** | `hard_deny` + audit log hash-chain. Fail-closed là tính năng |
| 5 | Verification | **PRESERVE_STRENGTHEN** | Fail-closed completion **đã có** ([`complete.rs:228-240`](../../agent/wind-agent/src/execution/execution_loop/complete.rs#L228-L240)). Cần *thang* ladder tường minh, không cần viết lại |
| 6 | Tool runtime | **PRESERVE_BENCHMARK** | Typed schema, effect receipt, Job Object tree cleanup |
| 7 | Context engine | **PRESERVE_MEASURE** | Tree-sitter index cắm vào 28 builtin tool lúc bootstrap ([`runtime_builder.rs:244-289`](../../runtime/wind-runtime/src/composition/runtime_builder.rs#L244-L289)) |
| 8 | Agent kernel loop | **EVOLVE** | Có và đang wired. Tối ưu **sau khi** có benchmark |
| 9 | Model router | **EXTEND** | Có health circuit breaker + cost accounting, nhưng **không có tín hiệu chất lượng runtime** |
| 10 | Delegation | **FIX_BENCHMARK** | Budget cap **đã enforce** (không chỉ config). Join semantics còn đỏ — **WIP của người dùng, không đụng** |
| 11 | Decision Engine | **NEW** | `grep 'DecisionEngine\|decision_engine'` → **0 hit** toàn repo |
| 12 | Model telemetry | **NEW** | `grep 'latency_ema\|error_rate_ema\|invalid_tool_arg_rate'` → **0 hit** |
| 13 | Benchmark harness | **RESTORE** | `grep 'MicroBench\|WindBench\|swe_bench\|terminal_bench'` → **0 hit**. Commit `5229c1a` xoá `benchmark_runs/harness` |

### 1.1 Bốn giả định sai của bản roadmap cũ

Bản HTML cũ tồn tại 22 mục và có 4 chỗ cần nói thẳng là sai:

| Bản cũ nói | Thực tế | Bằng chứng |
|---|---|---|
| "Không tái tạo 38 crate, bắt đầu 8–12 crate" | Cấu trúc hexagonal + `CAPABILITY.toml` **đang chạy và có gate**. Dựng cây mới = vứt hệ thống catalog đã hoàn thiện | 20 manifest, `scripts/generate-capability-catalog.py --check` |
| "JSONL trước, SQLite sau" | SQLite **đã là** primary store: 14 migration, WAL, FK, append-only | `migrations/sqlite/`, [`connection.rs:51`](../../infrastructure/platform/wind-platform/src/database/connection.rs#L51) |
| `Blocked` là trạng thái sẵn có | [`state.rs`](../../agent/wind-agent/src/domain/state.rs) chỉ có 5: Created / Running / Completed / Cancelled / Failed. **`Blocked` không tồn tại** | Đọc trực tiếp enum |
| "Runtime integrity đã wired production" | Quá mạnh. Đúng hơn: *cơ chế fail-closed đã wired; đường production chưa chứng nhận* | 25 fail trong 57 là cờ deny đang chạy |

**Về `Blocked`:** nếu cần, thêm nó như **thay đổi đề xuất** qua enum riêng
`ExecutionDisposition` tách khỏi `TurnState`. Tách vì `TurnState` là trạng thái
vòng đời turn; "bị chặn chờ quyết định" là **quyết định thực thi**, không phải
trạng thái sống. Gộp chung sẽ làm `is_terminal()` sai.

---

## 2. Thứ tự 8 phase

```
Phase 0  Ground truth          ← đang ở đây, không đổi kiến trúc
Phase 1  Benchmark harness     ← mẫu số để so
Phase 2  Decision Engine
Phase 3  Model profile + telemetry
Phase 4  AUTO routing
Phase 5  Context / loop
Phase 6  Delegation
Phase 7  Codex / Claude parity
```

Mỗi mục mang 5 trường: **STATUS · EVIDENCE · CHANGE · METRIC · GATE**.

---

### Phase 0 — Thiết lập ground truth

**Mục tiêu:** có số đo đúng trước khi viết dòng code đầu tiên của V2.
**Cấm:** mọi thay đổi kiến trúc ở phase này.

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P0.1 Chốt SHA + worktree state | DONE | `fd43bc0`, 83 file sửa | Ghi vào mọi doc | 0 doc thiếu nguồn | 3 file Phase 0 đều có dòng này |
| P0.2 Đếm quy mô kèm phương pháp | DONE | 305.036 dòng | `find … \| xargs wc -l`, cộng mọi dòng trừ `total` | Số phải tái lập được | Có lệnh trong `BASELINE.json.measurement_method` |
| P0.3 Đếm bảng/index | DONE | 38 + 48 | Tách tên bảng, `sort -u` | Không đếm trùm `IF NOT EXISTS` | Hai lần đếm sai đã ghi `known_correction` |
| P0.4 Xác nhận phần **không** có | DONE | 6 grep → 0 hit | Không suy đoán, đếm bằng grep | 0 mục "chưa kiểm" | `BASELINE.json.verified_absences` |
| P0.5 Chạy test workspace | DONE | 2.452/57/17 | `--all-features --no-fail-fast -- --test-threads=1` | 2 lần chạy, phủ 37/38 crate | Log + `.result.json` lưu lại |
| P0.6 **Phân loại failure** | DONE | [`FAILURE_TAXONOMY.md`](FAILURE_TAXONOMY.md) | Tách môi trường / code / WIP | 57/57 có nhóm | 56 môi trường · 1 code · 1 chưa xác nhận · 7 WIP |
| P0.7 Chạy nốt `wind-adapters` | **DONE** | 317 pass / 1 fail / 1 ignored, 35 target, `--no-fail-fast`; log `evidence/p00/adapters/run.log` | Đã chạy, đã ghi `BASELINE.json` | Ground truth **38/38 crate** | 35 header = 35 `test result:`, 33/33 file test khai có mặt; fail lẻ là S6 môi trường |
| P0.8 Quyết định sandbox cho CI | **DONE** | Chọn **lựa chọn 2** (tách job); lựa chọn 3 bị loại vĩnh viễn — `FAILURE_TAXONOMY.md` §4.2 | Tách 9 target S1 ra `ci-sandbox-capability`, thêm `--test-threads=1` vào `ci-rust-test` + `scripts/test.ps1` | 9 target, 22/25 fail có chữ ký `POLICY_DENIED` | Fail-closed **không** bị tắt; job tự đo capability của runner thay vì giả định |
| P0.9 Dọn file sửa | **DONE** | 18 file, +495 / −119; tất cả là sweep gỡ `wind-integration-resolve` | Giữ toàn bộ — commit `8de9241`, không revert | Worktree sạch | Catalog `--check` xanh + `wind-architecture-tests` 7 pass |
| P0.10 Chốt ADR về roadmap | **DONE** | [`ADR-022`](../adr/ADR-022-roadmap-v2-back-into-tracking.md) | ADR giải thích đưa roadmap V2 vào tracking | 1 ADR | **Đính chính:** `5229c1a` xoá `Plan_v1.md` + deck HTML, **không** xoá roadmap; `16956cd` mới thêm roadmap vào |

**Output duy nhất của Phase 0:** `CURRENT_STATE.md` · `BASELINE.json` ·
`FAILURE_TAXONOMY.md`. Không output thứ tư.

**Exit gate:** `wind-adapters` có số chạy trọn · quyết định sandbox được ghi ·
worktree sạch hoặc ghi rõ phạm vi đo · `BASELINE.json` tái sinh được từ cùng
lệnh.

---

### Phase 1 — Benchmark harness

**Mục tiêu:** có mẫu số. **Không** sửa hành vi agent.

`evaluation/tasks/` đã có 6 `task.toml` + 6 `oracle.json` — nhưng **không loader
nào đọc** (grep `task.toml|read_to_string` trong `evaluation/` → 0 hit). Đây là
tài sản có sẵn bị bỏ rơi, không phải thứ phải viết mới.

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P1.1 Loader cho `evaluation/tasks/*.toml` | TODO | 6 task + 6 oracle, 0 loader | Đọc + validate oracle | 6 task load được | Test load hết 6 |
| P1.2 Bộ task có điểm số | TODO | Bản cũ đề cập Terminal-Bench | ≥ 30 task, phân tầng | Reward 0/1 mỗi task | Không task nào điểm 0 rỗng |
| P1.3 Oracle tái lập **không cần model** | TODO | Lịch sử: oracle 5/5, agent 2/10 | Harness phải lành trước khi đo agent | Oracle **100%** | **Oracle < 100% → harness hỏng, dừng** |
| P1.4 Chạy `wind-adapters` qua harness | TODO | 33 `tests/*.rs` chưa từng chạy trọn | Ưu tiên cao nhất — crate lớn nhất | Số task pass | Chặn exit gate |
| P1.5 Chốt số baseline | TODO | — | Chạy 3 lần, lấy median | `X` = pass rate trên `N` task | **Ghi `X` vào `BASELINE.json`** |
| P1.6 CI job bench | TODO | `ci.yml` grep `bench\|eval` → 0 hit | Job riêng, không chặn PR | 1 job | Job chạy được |

**Luật chống gian lận** — không có luật này thì số đo chỉ đo khả năng tự dối mình:

1. **Task không nằm trong context của agent.** Đọc `task.toml` từ host, không
   từ repo agent đang sửa.
2. **Oracle phải lành trước.** Oracle 5/5 là chuẩn. Harness đỏ thì mọi số agent
   đo sau đó vô nghĩa.
3. **Phân biệt 0 thật với 0 rỗng.** 0 điểm vì model làm sai ≠ 0 điểm vì không
   có request nào tới. Kiểm `model_requests` trước khi trích số.
4. **Cùng bộ task, cùng dataset sha.** `qwen3.8-flash-next-free` 0/12 trên 12
   task, `mimo-v2.6-flash` 2/12 trên **cùng** bộ đó, cùng sha256 → harness chấm
   được; model free thì không. **Đừng đặt cổng chất lượng lên model free.**
5. **n=10 là nhiễu.** Không coi 1/10 vs 2/10 là so sánh được.
6. **Ghi `r1` vs `c1` riêng.** Không gộp.

**Exit gate:** oracle 100% · `X` ghi vào `BASELINE.json` với đủ 6 trường trên ·
CI job xanh · `wind-adapters` có số.

---

### Phase 2 — Decision Engine

Chỉ bắt đầu khi Phase 1 có `X`.

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P2.1 Schema quyết định | TODO | 0 hit `DecisionEngine` | Typed: task kind, confidence, evidence refs | Enum đóng, không `String` | Schema test |
| P2.2 Nguồn tín hiệu | TODO | Kernel loop có sẵn | Đọc từ observe/infer/act, **không** suy đoán | Mọi quyết định có ≥1 evidence | Không có quyết định không evidence |
| P2.3 Tích hợp capability catalog | TODO | 20 manifest + gate | **Dùng** catalog. Tuyệt đối không registry thứ hai | 1 nguồn sự thật | `generate-capability-catalog.py --check` xanh |
| P2.4 Ghi quyết định ra `decision_runs` | TODO | SQLite đã có | **Migration mới**, không phá bảng cũ | Migration đủ 2 chiều | Rollback test |
| P2.5 A/B: engine bật vs tắt | TODO | — | Chạy cùng bộ task | Δ ≥ +5% trên `N` ≥ 30 | Không vượt ngưỡng → **giữ engine tắt** |

**Điều khoản buộc:**

- Decision Engine **không** được bỏ qua completion policy fail-closed.
  [`complete.rs:228-240`](../../agent/wind-agent/src/execution/execution_loop/complete.rs#L228-L240)
  là bất biến.
- Không ghi `Blocked` vào `TurnState`. Nếu cần → `ExecutionDisposition` riêng.
- Confidence là **số có mẫu số**, không phải cảm giác.

**Exit gate:** A/B có bằng chứng, hoặc engine bị tắt và ghi lại lý do.

---

### Phase 3 — Model profile + runtime telemetry

**Ngang hàng với Phase 2 về mức ưu tiên** — không phải phụ trợ của nó.

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P3.1 Bảng `model_runtime_stats` | TODO | 0 hit `latency_ema` | **Migration mới** | Số dòng tăng theo thời gian | Không rò rỉ PII |
| P3.2 Ghi mọi lần gọi model | TODO | `failed_request_cost.rs` đã có nền | Ghi success / cost / latency / tool-arg-error | 4 trường × mọi request | Không mất request |
| P3.3 EMA theo model | TODO | Health hiện là counter ([`health.rs:272-367`](../../services/router/wind-model/src/routing/health.rs#L272-L367) là logic đếm; [`:82-100`](../../services/router/wind-model/src/routing/health.rs#L82-L100) chỉ là struct knob) | Thêm smoothing, **giữ** breaker | α ghi trong config | Có cả breaker lẫn EMA |
| P3.4 `invalid_tool_arg_rate` | TODO | 0 hit | Đo **từng model** | Phân biệt được model làm tool call sai | Tách được 2 model |
| P3.5 Tách 0 thật / 0 rỗng | TODO | Bài học lịch sử | Không ghi 0 khi chưa có request | 0 ⇒ có ≥1 request | Không nhận `None` là 0 |

**Exit gate:** cùng một task cho ≥ 2 model → telemetry phân biệt được chúng.

---

### Phase 4 — Routing AUTO

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P4.1 AUTO là chế độ mặc định | TODO | `reasoning_effort` hiện chỉ là **validate**, không *chọn* ([`request.rs:60-67`](../../services/router/wind-model/src/domain/request.rs#L60-L67); field khai ở [`:31`](../../services/router/wind-model/src/domain/request.rs#L31)) | Chọn effort/model theo tín hiệu P3 | Task phức tạp → model mạnh | **Không đổi** khi thiếu tín hiệu |
| P4.2 Cost-aware | TODO | Có cost accounting | Ngân sách theo task class | $/task ≤ baseline | Không vượt |
| P4.3 Fallback chain | TODO | Đã có | Kiểm chuỗi còn đúng | Failover không mất task | Tất cả node fail → fail rõ ràng |
| P4.4 A/B AUTO vs manual | TODO | — | Cùng bộ task | Δ quality, Δ cost | Báo cáo **cả hai** |

**Điều khoản:** AUTO **không** được phép trả về kết quả kém hơn chỉ vì tiết kiệm
tiền. Số liệu phải có cả quality lẫn cost.

**Exit gate:** A/B có số, không có tuyên bố suông.

---

### Phase 5 — Context & loop

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P5.1 Đo context cost | TODO | `context_economics_probe.rs` đã có | Mở rộng thay vì viết mới | token/turn | — |
| P5.2 Cắt context thừa | TODO | 28 tool đã index | Theo telemetry | Δ token/turn | Không tăng fail |
| P5.3 Loop nudge | TODO | `loop_nudge_lets_the_model_recover` | Dùng tín hiệu P3 | Số nudge/turn | Nudge không thành vòng lặp |
| P5.4 Dedupe lặp | TODO | `duplicate_read_is_suppressed_and_reported` | Giữ, đo lại | Read trùng giảm | Không giấu read |

**Exit gate:** A/B trên ≥ 30 task, báo cả quality lẫn token.

---

### Phase 6 — Delegation

> **WIP của người dùng. Không đụng.** Ghi vào roadmap để thấy vị trí, không phải
> để nhận việc.

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P6.1 Join semantics | **WIP — user** | 7 fail, target chạy 480,58s | *Không sửa* | — | Chủ sở hữu quyết định |
| P6.2 Tách khỏi gate chính | TODO | 480s mỗi lần chạy | Tách hoặc chấp nhận | Thời gian gate | Gate không tốn 8 phút vì test biết trước đỏ |
| P6.3 Budget cap | **DONE** | `max_children_per_parent: 8`, kiểm thật tại `runtime.rs:507-515` | Không làm gì | — | Đã enforce, không phải config |

**Exit gate:** **không tự đặt.** Chờ chủ sở hữu.

---

### Phase 7 — Parity Codex / Claude

| Mục | STATUS | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|
| P7.1 Chạy cùng bộ task | TODO | Cần `X` từ P1.5 | Cùng harness | Hai cột đối chiếu | Cùng task, cùng dataset sha |
| P7.2 Bóc sai khác | TODO | — | Phân loại FAIL theo `FAILURE_TAXONOMY.md` | Mỗi FAIL có nhóm | 0 fail không phân loại |
| P7.3 Đo đánh đổi | TODO | — | Quality / cost / latency | 3 trục | Không tối ưu 1 trục giữ 2 trục |

**Exit gate:** bảng đối chiếu có 3 trục, mọi FAIL đã phân loại.

---

## 3. Rủi ro

| Rủi ro | Dấu hiệu sớm | Giảm bằng |
|---|---|---|
| Tối ưu cái chưa đo | Sửa code trước khi có `X` | Phase 1 chặn Phase 2 |
| Đo sai rồi tin | Con số đẹp, không tái lập được | Method kèm mọi số |
| Tắt fail-closed cho xanh | 25 fail biến mất sau một dòng config | `FAILURE_TAXONOMY.md` §4.2 liệt kê 3 lựa chọn kèm đánh đổi |
| Đo lại đường production | Tuyên bố "đã sẵn sàng" không kèm số | Chỉ nói *đã wired* / *chưa chứng nhận* |
| Registry thứ hai | Capability lạ xuất hiện ngoài `CAPABILITY.toml` | Gate catalog |
| Tối ưu trên tập thử quá nhỏ | Kết luận từ 10 task | ≥ 30 task, median 3 lần chạy |
| Benchmark harness hỏng | Oracle < 100% | **Oracle phải xanh trước** |
| Gate đỏ vì WIP | `delegation_join_production` 480s | P6.2 tách khỏi gate |

---

## 4. Definition of Done

Một mục chỉ **DONE** khi có đủ 5 trường:

- [ ] **STATUS** — trạng thái thật, không phải trạng thái mong muốn
- [ ] **EVIDENCE** — `file:line` đã mở đọc, hoặc số + phương pháp đo
- [ ] **CHANGE** — đã sửa gì, ở đâu
- [ ] **METRIC** — đo trước / sau bao nhiêu
- [ ] **GATE** — điều gì xanh mới coi là xong

Không có metric = không có đo = không có baseline = **không DONE**.

---

## 5. Điều tài liệu này không nói

- Không nói WindAgent "55–60% đúng". Không có mẫu số.
- Không nói 305.036 dòng là nhiều hay ít — chỉ là **con số**, kèm phương pháp.
- Không nói 25 fail sandbox là bug. Chúng là cờ deny **đang chạy đúng**.
- Không nói Phase 1→7 là tiến độ có thể hứa. Đây là thứ tự phụ thuộc, không
  phải lịch trình.
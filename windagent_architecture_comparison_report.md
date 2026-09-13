# BÁO CÁO SO SÁNH KIẾN TRÚC
## WindAgent hiện tại (as-is) vs. Wind Agent Core V2 (to-be)

> Nguồn đối chiếu: `windagent_target_architecture.md` (1886 dòng)
> Phạm vi khảo sát: toàn bộ workspace Rust (`crates/`, `apps/`), CI, tài liệu kiến trúc, artifacts G04 stabilization, benchmark.
> Ngày lập: 2026-09-13 · Baseline: nhánh `fix/g04-full-stabilization-before-g05`, commit `d17480e`.

---

# 1. TÓM TẮT ĐIỀU HÀNH

Kiến trúc hiện tại là một **modular monolith 23 workspace member** chia theo *layer/subsystem* (`wind-domain`, `wind-contracts`, `wind-storage`, `wind-agent-runtime`, ...). Đây là kiến trúc **đã được chứng minh đúng về runtime**: 390 test pass, 0 fail, protected-file violation = 0 trong benchmark, toàn bộ bug B01–B08 của G04 đã được sửa và khóa bằng test.

Kiến trúc đích Core V2 không phủ nhận các thành tựu đó. Nó tái tổ chức cùng chức năng theo trục **capability** (`core/agent`, `core/model`, `core/session`, ...) với 4 mục tiêu:

1. **AI code locality** — sửa termination/bug ở đâu thì chỉ đọc 2–3 thư mục, không grep 15 crate.
2. **Ownership rõ ràng** — port nằm trong core, implementation nằm ở adapter/platform.
3. **Invariant thành architecture gate** — mọi bug B01–B07 trở thành test không thể tái phát.
4. **Giảm số crate** 23 → 12–15, giới hạn file >1000 LOC.

**Kết luận nhanh:** hiện tại đạt ~35–40% mục tiêu Core V2. Phần *behavior/runtime correctness* đã đạt. Phần *structural/ownership/AI-navigation* chưa đạt. Khoảng cách lớn nhất, xếp theo mức độ:

| # | Khoảng cách | Mức độ |
|---|---|---|
| 1 | Không có `core/kernel`; identity/error/time/cancellation/event nằm rải rác ở `wind-domain` + `wind-contracts` | Cao |
| 2 | `wind-agent-runtime/src/service.rs` = 1.561 LOC, phụ thuộc 10 crate, nắm storage + events + gateway + catalog + config + cancellation | Cao |
| 3 | Không tách `core / adapters / platform / runtime`; toàn bộ nằm trong `crates/` ngang hàng | Cao |
| 4 | 6 file >1000 LOC vi phạm chính sách §28 (repository 2.345 LOC, service 1.561, ...) | Cao |
| 5 | Core crate phụ thuộc adapter/platform: gateway→providers, agent→storage, tooling→rusqlite(dev)/windows-sys, workspace/artifacts→windows-sys | Trung bình–cao |
| 6 | Không có subsystem `memory`; không có `intelligence/` Python thực; không có desktop/web/daemon | Trung bình |
| 7 | Test kiến trúc chỉ ở mức CLI metadata checker; thiếu `tests/architecture/` toàn workspace (file size, cyclic, public surface) | Trung bình |
| 8 | Không có README/ARCHITECTURE.md cấp module cho AI | Trung bình |

---

# 2. PHƯƠNG PHÁP ĐO

| Hạng mục | Nguồn |
|---|---|
| Cấu trúc & phụ thuộc | `Cargo.toml` workspace + từng crate, `docs/13-dependency-model.md` |
| Quy mô code | đo trực tiếp 182 file `.rs` (loại `target/`, `artifacts/`, `.venv/`): **47.082 LOC** |
| God-file | xếp hạng theo LOC từng file |
| Chất lượng runtime | `artifacts/g04-stabilization/01..11`, `390 passed / 0 failed / 1 ignored` |
| Benchmark | `10-performance-analysis.md`, `09-opencode-comparison.json` |
| Bảo vệ kiến trúc | `.github/workflows/ci.yml`, `scripts/check-deps.ps1`, `tests/architecture/*.json`, test allowlist dependency |
| Invariant | `docs/14-production-invariants.md`, `artifacts/g04-stabilization/03-runtime-map.md` |

---

# 3. KIẾN TRÚC HIỆN TẠI (AS-IS)

## 3.1 Quy mô

- **23 workspace members**: 22 crate trong `crates/` + 1 binary `apps/cli`.
- **47.082 LOC Rust / 182 file** (bao gồm test).
- **391 `#[test]`** (390 pass, 1 ignored — live provider smoke).
- CI blocking gồm: fmt, clippy `-D warnings`, build, test, contract, schema, dependency, config, redaction, CLI, G02/G04 suites, Windows security.

## 3.2 Phân bố LOC theo crate

| Crate | LOC | Vai trò hiện tại |
|---|---:|---|
| wind-storage | 6.671 | SQLite, migration, writer queue, repository (2 file khổng lồ) |
| wind-app | 5.836 | Composition root + handlers + doctor + tooling wiring |
| wind-tool-runtime | 5.527 | Registry, pipeline, process executor, windows sandbox |
| wind-contracts | 4.401 | DTO, model, event envelope, command, policy, schema, ports |
| wind-agent-runtime | 3.201 | Direct agent + coding loop + verification |
| wind-model-gateway | 2.547 | Attempts, retry/fallback, commitment, assembler |
| wind-config | 2.248 | Config load/validate (wind/providers/tools/policy/sandbox) |
| wind-providers | 1.922 | OpenRouter adapter + SSE + scripted provider |
| wind-domain | 1.736 | IDs, states, values, errors |
| wind-workspace | 1.569 | Path authority, workspace resolution |
| wind-session-runtime | 953 | Session lifecycle + snapshot |
| wind-observability | 714 | Logging/redaction |
| wind-artifacts | 709 | Atomic artifact store |
| wind-approval | 661 | Approval flow |
| wind-secrets | 650 | Windows credential store |
| wind-sandbox | 619 | Sandbox profile |
| wind-event-runtime | 571 | Event store/bus |
| wind-policy | 511 | Policy evaluator |
| wind-model-catalog | 502 | Static catalog |
| wind-context-core | 292 | Context builder tối thiểu |
| wind-command-runtime | 269 | Command dispatch/idempotency |
| wind-instruction-runtime | 149 | Instruction set |

Ngoài ra `apps/cli` = 4.824 LOC.

## 3.3 Đồ thị phụ thuộc hiện tại (rút gọn)

```text
apps/cli ──► wind-app ──► (21 crate còn lại) ──► wind-domain
                 │
                 ├─► wind-storage ──► rusqlite
                 ├─► wind-model-gateway ──► wind-providers ──► reqwest/tokio
                 ├─► wind-tool-runtime ──► wind-policy/approval/sandbox + wind-storage + windows-sys
                 └─► wind-agent-runtime ──► wind-storage + wind-model-gateway + wind-model-catalog
                                            + wind-secrets* + wind-workspace + wind-context-core
```

`*` `wind-secrets` được khai báo trong `wind-agent-runtime/Cargo.toml` nhưng **không có file src nào dùng** → dead dependency, minh chứng ownership không rõ.

```text
wind-contracts ──► wind-domain
wind-context-core ──► wind-instruction-runtime
```

- Không có crate `kernel`.
- `wind-event-runtime`, `wind-command-runtime`, `wind-artifacts`, `wind-workspace` đều là "runtime" ngang cấp, không thuộc `platform/` hay `adapters/`.
- Chiều phụ thuộc hợp lệ về layer (không cycle), nhưng **không phân biệt core/adapter/platform**.

## 3.4 Runtime correctness hiện tại (điểm mạnh)

Từ `03-runtime-map.md` + `04-bug-inventory.md` + test suite:

| Seam | Invariant đã khóa | Bằng chứng |
|---|---|---|
| Provider adapter | reasoning alias canonical hóa 1 lần; mọi delta tính là stream activity | `openrouter.rs` unit tests |
| Model gateway | không retry/fallback sau commitment; **đúng 1 terminal Error** | `gateway_pipeline.rs` |
| Agent runtime | turn chỉ COMPLETED khi output usable; coding turn COMPLETED chỉ sau verification PASS | `g04_stabilization.rs` |
| Agent runtime | terminal state không thể hồi sinh | `terminal_turn_cannot_be_resurrected` + `start_running_if_nonterminal` |
| Tool runtime | invalid call không bao giờ dispatch; terminal event chỉ khi row thực sự đổi | `pipeline.rs` + `tool_pipeline.rs` |
| Verification | feedback chứa command + stdout/stderr tail | `verification_failure_feedback_includes_command_output` |
| Workspace | protected path không thể mutate | `path_authority.rs` (benchmark: 0 violation) |

Benchmark after-fix (`10-performance-analysis.md`):

| Metric | Trước | Sau | Δ |
|---|---:|---:|---:|
| Success rate | 83,3% | **94,4%** | +11,1 pp |
| Wall median | 359,4 s | **192,9 s** | −46,3% |
| Tool calls median | 16 | **12** | −25,0% |
| Output tokens median | 18.022 | **8.350** | −53,7% |
| Protected violations | 0 | **0** | — |

So với OpenCode cùng model: Wind 17/18 vs 15/18 (3 lỗi của OpenCode là sửa protected file); nhưng latency Wind 192,9 s vs 97,8 s và duplicate calls 19 vs 7 → **đây chính là vùng §35 của kiến trúc đích muốn tối ưu có địa chỉ**.

---

# 4. KIẾN TRÚC ĐÍCH CORE V2 (TO-BE, TÓM TẮT)

```text
apps/ (cli, daemon, desktop, web)
   │
runtime/ (composition, bootstrap, lifecycle, diagnostics)
   │
core/ (agent, session, model, context, tooling, workspace, security, memory, kernel)
   │                         ▲
   │ ports                   │ implements ports
   ▼                         │
adapters/ (providers, tools, persistence, filesystem, browser, desktop, secrets, messaging)
platform/ (database, filesystem, process, network, ipc, os, observability, configuration)
intelligence/ (planning, retrieval, review, summarization, research, evaluation — Python, không có execution authority)
```

Nguyên tắc chi phối:

```text
COLOCATE WHAT CHANGES TOGETHER
HIDE WHAT DOES NOT MATTER TO THE CALLER
MAKE INVALID STATE TRANSITIONS HARD TO EXPRESS
MAKE OWNERSHIP OBVIOUS FROM THE FILE TREE
MAKE THE FIRST FILE AN AI OPENS THE RIGHT FILE
```

Đích crate: **12–15**, không >20. Core không import adapter/SQLite/reqwest/Tauri/Clap.

---

# 5. SO SÁNH CHI TIẾT THEO TỪNG MỤC TIÊU CỦA CORE V2

## 5.1 Kiểu kiến trúc & số crate (§2, §39, §40)

| Tiêu chí | Hiện tại | Core V2 | Đánh giá |
|---|---|---|---|
| Đơn vị tổ chức | Subsystem/layer crate (`wind-storage`, `wind-agent-runtime`, ...) | Capability (`core/agent`, `core/model`, ...) | ❌ Chưa |
| Số crate | **23** | **12–15** | ❌ Chưa (vượt 8–11) |
| Dependency direction | layer → layer, không có vùng core/adapter/platform | apps → runtime → core → kernel; adapter → port; không cycle | ⚠️ Một phần (không cycle, nhưng không có vùng) |
| Micro-crate | Có crate 149–292 LOC (`wind-instruction-runtime`, `wind-context-core`) | Gom vào capability cha | ❌ Chưa |
| Port & Adapter | Trait `ModelGateway`/`ToolExecutor` tồn tại ở `wind-contracts/ports.rs` | Port nằm trong chính module sở hữu (`agent/ports/model_port.rs`, ...) | ⚠️ Một phần |
| Composition Root | `wind-app/src/runtime.rs::Runtime::open()` (779 LOC) | `runtime/composition` tách bootstrap/lifecycle/diagnostics | ⚠️ Một phần |

**Nhận xét:** hiện tại là "đúng chiều phụ thuộc nhưng sai địa chỉ". Ví dụ tìm "agent bị timeout do đâu" phải đi qua `wind-agent-runtime/service.rs` (1.561 LOC) + `wind-contracts/model.rs` (1.117 LOC) + `wind-model-gateway/service.rs` (917 LOC) — 3 crate, ~3.600 LOC. Mục tiêu Core V2 yêu cầu 2 thư mục `core/agent/termination` + `core/agent/execution`.

## 5.2 Shared Kernel (§5)

| Yêu cầu Core V2 | Hiện tại | Đánh giá |
|---|---|---|
| `kernel/identity` (session/turn/task/agent/event/correlation id) | `wind-domain/src/ids.rs` (8,1 KB) | ✅ Có nhưng nằm trong crate domain, không gọi là kernel |
| `kernel/error` (error_code, runtime_error, result) | `wind-domain/src/error.rs` (18,7 KB) + `wind-contracts/src/error.rs` | ⚠️ Tách 2 nơi |
| `kernel/time` (clock, timestamp) | `wind-contracts/src/ports.rs::Clock` + `wind-domain/src/value.rs::Timestamp` | ⚠️ Tách 2 crate |
| `kernel/cancellation` (token, reason) | `wind-contracts/src/model.rs::CancelToken` | ⚠️ Nằm trong model contract |
| `kernel/event` (event_id, metadata) | `wind-contracts/src/event.rs` | ⚠️ Nằm trong contracts |
| Kernel "cực nhỏ, không business concept" | `wind-domain` chứa cả `SessionState`, `TurnState`, `AgentStrategy` (business concept) | ❌ Vi phạm: domain đang lẫn kernel + business vocabulary |

**Kết luận:** Core V2 cần tách `wind-kernel` trước tiên (Migration M1) như tài liệu đề xuất. Hiện tại `wind-domain` đúng vai trò "domain model", nhưng kernel concept không có nhà riêng; `wind-contracts` đang là "god contract crate" 4.401 LOC trộn kernel + DTO + event + command + policy + schema.

## 5.3 Agent Core (§6, §7, §8, §9)

### a) Cấu trúc module

| Yêu cầu Core V2 | Hiện tại |
|---|---|
| `domain/` (agent, turn, turn_state, turn_phase, strategy, budget, error) | Không tách; `TurnState`/`TurnPhase` ở `wind-domain/state.rs`; `CodingBudget` ở `coding.rs` |
| `execution/` (execute_turn, execution_loop, model_step, tool_step, transition, execution_context) | `service.rs::run_turn_step` (khoảng 700 dòng) + `coding.rs::run` (450+ dòng) |
| `completion/` (classifier, truncated, reasoning_only, recovery_nudge) | `types.rs::CompletionOutput` + logic rải trong `service.rs`/`coding.rs` |
| `termination/` (policy, stop_condition, loop_detector, timeout) | Rải trong `CodingLoop` budget và `RequestTimeouts` |
| `verification/` | Có file riêng `verification.rs` (423 LOC) nhưng nằm chung crate |
| `recovery/` (retry, repair, replan, rollback, escalation) | Chỉ có repair round trong coding loop; retry ở gateway |
| `cancellation/` | `AgentRuntime.cancellations: Mutex<BTreeMap>` + `CancelRegistration` trong `service.rs` |
| `ports/` (model, context, tool, turn_repository, session_reader, event_publisher, verifier) | Không có; import trực tiếp `wind-storage::{...Repository...}` |

### b) God service

Tài liệu đích viết: *"service.rs khoảng 57 KB ... nắm storage, events, gateway, catalog, config và cancellation state"*.

Thực tế hiện tại **tệ hơn số liệu tài liệu**:

```text
crates/wind-agent-runtime/src/service.rs
  = 66.153 bytes (tài liệu ghi ~57 KB)
  = 1.561 LOC
  = 1 file, 1 struct AgentRuntime
```

`AgentRuntime` giữ 10 field: `storage, events, bus, ids, clock, gateway, catalog, config, cancellations, request_counter` (`service.rs:79-90`). Đây đúng là "god service" mà §28 muốn chặn.

### c) Completion là first-class (§8)

- ✅ `CompletionOutput` đã tồn tại (`types.rs:95`): `Text | ToolCalls | ReasoningOnly | Empty | Truncated | Filtered`, có `is_usable()`. Đây là kết quả sửa B02.
- ⚠️ Nhưng enum chưa mang payload (`Complete(CompletedResponse)`, `Truncated(TruncatedResponse)` như §8); classifier chưa là module riêng; `finish_reason` từ provider vẫn đi qua gateway/agent theo đường hiện tại.
- ⚠️ Chưa có `recovery_nudge.rs` độc lập; nudge nằm trong `coding.rs::unusable_output_feedback`.

### d) Turn state machine (§9)

- ✅ Có `TurnState` (CREATED/RUNNING/COMPLETED/CANCELLED/FAILED) + `TurnPhase` (WAITING_MODEL/WAITING_TOOL/WAITING_APPROVAL/VERIFYING/PAUSED/RECOVERY_HOLD) + guard `start_running_if_nonterminal` (`wind-storage/repository.rs:632`) — invariant "terminal không hồi sinh" đã được test.
- ❌ Chưa có `TurnStateMachine::transition()` là **cổng duy nhất**. Hiện `service.rs` vẫn gọi `set_turn_phase` và `finish_state`/update trực tiếp qua repository (ví dụ `service.rs:743, 781, 791, 985, 998, 1311`). Target yêu cầu repository **không** sở hữu business transition rule; hiện tại một phần rule nằm trong SQL `WHERE state IN ('CREATED','RUNNING')` của `wind-storage` — tức business rule đang ở storage crate.

**Đánh giá chung Agent Core:** 40–50% mục tiêu. Behavior đúng, cấu trúc chưa.

## 5.4 Session Core (§10)

| Yêu cầu Core V2 | Hiện tại | Đánh giá |
|---|---|---|
| `domain/` session/snapshot/history | `wind-session-runtime` có `service.rs`, `history.rs`, snapshot | ✅ |
| `lifecycle/` create/resume/pause/fork/archive/delete | Có `create_session`, `fork_session`, archive/pause qua command handler (`service.rs` grep thấy `SessionCommand::Archive`, `session.paused`) | ⚠️ Có chức năng nhưng chưa tách file theo use-case |
| `recovery/` recover/restore/reconcile_turns | Recovery ở `wind-app/src/recovery.rs` + `wind-storage`; không thuộc session module | ❌ Sai owner |
| `history/compaction` | Chưa có (context ghi rõ "semantic compaction G06") | ❌ Chưa |
| Sở hữu session authority | `wind-session-runtime` (953 LOC) | ✅ |

## 5.5 Model Core & Streaming (§11)

| Yêu cầu Core V2 | Hiện tại | Đánh giá |
|---|---|---|
| `domain/` model/provider/capability/request/response/usage/pricing/error | `wind-contracts/model.rs` (1.117 LOC) + `wind-model-catalog` (502 LOC) | ⚠️ Domain model nằm ở contracts, không thuộc `core/model` |
| `routing/` router/candidate/health/cost/fallback | Retry + candidate order có trong `wind-model-gateway/service.rs` (917 LOC), chưa tách `routing/` | ⚠️ Một phần |
| `streaming/` stream_event/assembler/activity/commitment/terminal_guard | `wind-model-gateway/assembler.rs` (468 LOC) + `metrics.rs`; `wind-providers/sse.rs` | ⚠️ Hiện thực đúng (B01/B05 fixed) nhưng trải 2 crate |
| `catalog/` | `wind-model-catalog` | ✅ |
| `application/` complete/stream/discover/test_connection | Gateway service | ⚠️ Chưa tách |
| `ports/provider_port` | Trait `ModelGateway` ở `wind-contracts/ports.rs`; `wind-providers/adapter.rs` | ⚠️ Port ở contracts |
| Invariant "reasoning activity counts as activity" + "exactly one terminal outcome" | ✅ Đã fix và test | ✅ Behavior đạt |

**Vấn đề ownership:** `wind-model-gateway` (core theo mapping §36) **phụ thuộc trực tiếp `wind-providers`** và `wind-secrets`. Theo §12 "Agent không biết Google/Groq/OpenAI", nhưng hiện tại gateway (tầng core) biết adapter provider cụ thể → đảo chiều Ports & Adapters.

## 5.6 Provider Adapters (§12)

- Hiện có **1 provider thật** (`openrouter.rs`, 840 LOC) + `scripted.rs` cho test. Target liệt kê 10 adapter (`openai`, `google`, `groq`, `mistral`, `openrouter`, `opencode`, `zen`, `kiraai`, `nvidia`, `ollama`, `openai_compatible`) → **thiếu 9**.
- `wind-providers` là crate phẳng 5 file, chưa chia thư mục theo provider. Hiện `openrouter.rs` chứa cả logic chung OpenAI-compatible (sẽ khó mở rộng khi thêm provider).

## 5.7 Context Core (§13)

- `wind-context-core` (292 LOC, 1 file) + `wind-instruction-runtime` (149 LOC, 1 file) — đúng như tài liệu nói, nên gom thành `core/context`.
- Chưa có: `instruction/compiler.rs`, `history/selection.rs`, `budget/allocation.rs`, `provenance/`, `ports/memory_reader.rs`, `ports/instruction_source.rs`.
- Hiện chỉ hỗ trợ 2 chiến lược: reject hoặc cắt history cũ nhất (deterministic), không semantic compaction.

## 5.8 Tooling Core & Tool Transition (§14, §15)

| Yêu cầu Core V2 | Hiện tại | Đánh giá |
|---|---|---|
| `domain/` tool/tool_call/tool_result/tool_error | `wind-contracts/tool.rs` (13,3 KB) + `dto.rs` | ⚠️ Domain ở contracts |
| `registry/` | `wind-tool-runtime/registry.rs` (7,2 KB) | ✅ |
| `execution/` execute/validate/normalize/timeout | `pipeline.rs` 1.247 LOC + `process.rs` 1.188 LOC | ⚠️ File quá lớn, gộp nhiều trách nhiệm |
| `lifecycle/` tool_state + transition | Nằm trong `pipeline.rs` | ⚠️ Chưa tách |
| `ports/` tool_executor/policy/audit | `contracts/ports.rs::ToolExecutor` | ⚠️ Ở contracts |
| Transition idempotent (`TransitionResult { previous, current, changed }`) | ✅ Đã có `changed` semantics sau B04; terminal event chỉ khi changed | ✅ Behavior đạt (trừ race test — gap B04) |
| Tool adapters tách riêng | `wind-tool-runtime/tools/{read,mutate,git,process_tools}` — tools nằm **trong** cùng crate runtime | ❌ Chưa tách `adapters/tools/` |

## 5.9 Security Core (§16)

- Hiện có 3 crate riêng: `wind-policy` (511) + `wind-approval` (661) + `wind-sandbox` (619) = 1.791 LOC. Target muốn **1 capability `core/security`** với `policy/`, `risk/`, `approval/`, `sandbox/`.
- ❌ Chưa có `risk/classifier` (filesystem/shell/network/credential classifier) như module riêng.
- ✅ Điểm mạnh phải giữ: protected-file compliance 0 violation (Wind) vs 3 (OpenCode); `path_authority.rs` test; sandbox AppContainer confinement test (`windows_sandbox.rs`).
- ✅ `windows-sys` chỉ nằm trong `wind-sandbox`, `wind-workspace`, `wind-artifacts`, `wind-secrets` (các crate capability) — target yêu cầu platform tách ra, nhưng ít nhất không rò vào agent/model.

## 5.10 Workspace Core (§17)

- `wind-workspace` (1.569 LOC): authority, path resolution, `ResolvedWorkspaceContext`. Chưa có `git/` (repository, branch, diff, checkpoint, rollback), `worktree/` (create/assign/merge/cleanup), `lock/`, `snapshot/`.
- Trong khi đó `docs/09-workspace-authority.md` mô tả worktree model — tài liệu đi trước code. Tài liệu đích §17 vẫn giữ định hướng này.
- Filesystem implementation hiện nằm ngay trong capability crate (`windows-sys` dep) thay vì platform/adapter.

## 5.11 Memory Core (§18)

- ❌ **Không tồn tại** bất kỳ crate/module memory nào (đã grep toàn bộ `crates/*.toml`: 0 kết quả).
- Lưu ý: bảng mapping §36 của tài liệu đích ghi `wind-memory-core → core/memory`, nhưng trong repo hiện tại **không có `wind-memory-core`**. Đây là sai lệch của chính tài liệu đích cần chỉnh (memory là hạng mục *mới*, không phải *di chuyển*).
- Hệ quả: các port `memory_reader` trong `core/context` và memory consolidation của Python (docs/01) chưa có chủ.

## 5.12 Persistence & Transaction boundary (§19, §20)

| Yêu cầu | Hiện tại | Đánh giá |
|---|---|---|
| `platform/database` cơ học (sqlite/connection/transaction/wal/pragma; migration/backup/restore/integrity) | `wind-storage` trộn cả cơ học DB **và** mapping domain | ❌ Trộn |
| Repository adapter tách theo module (`adapters/persistence/{session,agent,model,...}`) | `wind-storage/repository.rs` 2.345 LOC + `tool_repository.rs` 1.329 LOC chứa mọi repository | ❌ Trộn, 2 god file |
| API giàu semantics (`start_if_nonterminal`, `finish_if_running`) | `start_running_if_nonterminal` ✅; `finish_if_running` ❌ (chỉ có `finish_state` không guard đầy đủ) | ⚠️ Một phần |
| Không để Agent → SQLite detail | Agent không import SQLite trực tiếp, nhưng gọi trực tiếp `*Repository` (detail rò qua kiểu dữ liệu row) | ⚠️ Một phần |

Đây là **cặp đôi rủi ro cao nhất**: 3.674 LOC trong 2 file repository, và business rule terminal-state nằm trong SQL của `wind-storage`.

## 5.13 Messaging / Event (§21)

- `wind-event-runtime` (571 LOC) có EventBus/EventStore — tương lai là `platform/messaging`.
- ❌ Event definitions đang tập trung ở `wind-contracts/event.rs` (global contract crate) + payload JSON dựng bằng `serde_json::json!` rải rác trong `service.rs`, `session-runtime`, `tool-pipeline`. Target §21 yêu cầu event thuộc module owner (`core/agent/events.rs`, ...) và không có folder global trăm event schema.
- ⚠️ Payload hiện là `Map<String, Value>` không typed → AI khó biết event nào do module nào sở hữu.

## 5.14 Composition Root & WindRuntime (§22, §23)

- Hiện tại: `wind-app/src/runtime.rs::Runtime::open()` — 1 hàm ~200 dòng wiring 15+ thành phần; `Runtime` struct expose **rất nhiều internal handle qua public getter**: `storage()`, `bus()`, `gateway()`, `gateway_metrics()`, `model_catalog()`, `tooling()`, `providers_config()` (`runtime.rs:291-403`).
- Target §23: apps chỉ thấy facade (`SessionFacade`, `AgentFacade`, `ModelFacade`, `ToolFacade`), không truy cập repository/handle trực tiếp.
- `runtime/composition`, `runtime/bootstrap`, `runtime/lifecycle`, `runtime/diagnostics` chưa tách; `RecoveryCoordinator`, `doctor`, handlers nằm chung wind-app.

## 5.15 CLI (§24)

- `apps/cli` (4.824 LOC) có `commands/{chat, session, tooling, config, doctor, schema, backup, artifact, debug}` — gần khớp target (`chat, run, resume, session, model, provider, tool, doctor`).
- ✅ Có test `cli_dependencies_are_allowlisted` + `cli_does_not_bypass_the_application_facade` chặn CLI rò vào storage/provider.
- ⚠️ `commands/chat.rs` 665 LOC — theo §28 nằm ngưỡng review (400–700), chấp nhận được nhưng target muốn presentation/ tách stream/diff.

## 5.16 Desktop / Web / Daemon (§25)

- ❌ Chưa có bất kỳ app nào ngoài CLI. Không có `apps/desktop` (Tauri), `apps/web`, `apps/daemon`.
- ✅ Chưa có Tauri trong workspace (target: core không import Tauri — hiện đạt do chưa có).

## 5.17 Intelligence Layer (§26)

- ❌ Chỉ có `python/protocol_fixture/worker.py` + test protocol; **không có** planning/retrieval/review/summarization/research/evaluation.
- ✅ Ranh giới quyền hạn đã được thiết kế: `docs/01-authority-boundary.md` định nghĩa Python "advisory only", trait `WorkerClient` ở `wind-contracts/ports.rs`.
- ⚠️ Chưa có port `PlanningPort`/`SemanticReviewPort`/`RetrievalPort` cụ thể; IPC v1 schema có (`docs/contracts/ipc-v1.md`).

## 5.18 Quy tắc đặt tên file (§27)

Target ưu tiên `execute_turn.rs`, `cancel_turn.rs`, ... và tránh `service.rs`, `manager.rs`, `helper.rs`, `utils.rs`, `common.rs`, `misc.rs`, `types.rs`.

Hiện tại vi phạm rõ:

| File | Loại bị cấm |
|---|---|
| `wind-agent-runtime/src/service.rs` | service |
| `wind-model-gateway/src/service.rs` | service |
| `wind-session-runtime/src/service.rs` | service |
| `wind-agent-runtime/src/types.rs` | types |
| `wind-contracts/src/dto.rs` | types (chấp nhận?) |
| `wind-tool-runtime/src/registry.rs` | registry (không bị cấm tên nhưng gộp việc) |

Hệ quả AI-navigation: hỏi "cancel turn ở đâu" → phải biết nó nằm trong `service.rs:229 cancel_turn_in_tx` và `service.rs:306 signal_cancel`, không thể đoán từ tên file.

## 5.19 Chính sách kích thước file (§28)

Ngưỡng target: `<400` ok; `400–700` review; `700–1000` warning; `>1000` **architecture failure**.

Các file vượt 1.000 LOC:

| File | LOC | Vi phạm |
|---|---:|:--:|
| `wind-storage/src/repository.rs` | 2.345 | ❌ |
| `wind-agent-runtime/src/service.rs` | 1.561 | ❌ |
| `wind-storage/src/tool_repository.rs` | 1.329 | ❌ |
| `wind-tool-runtime/src/pipeline.rs` | 1.247 | ❌ |
| `wind-tool-runtime/src/process.rs` | 1.188 | ❌ |
| `wind-contracts/src/model.rs` | 1.117 | ❌ |

Mức warning (700–1000): `wind-model-gateway/service.rs` 917, `wind-providers/openrouter.rs` 840, `wind-app/runtime.rs` 779.

Tổng: **6 vi phạm cứng + 3 warning**. Target §28 nói rõ mục đích là "ngăn service.rs thành subsystem 50 KB" — hiện đúng là điều đang xảy ra.

## 5.20 Public surface & cross-module (§30, §31)

- Hiện `pub mod coding; pub mod service; pub mod types;` (`wind-agent-runtime/lib.rs:11-15`) — mọi thứ public; không có `pub(crate)` discipline.
- Cross-module: Agent gọi trực tiếp `wind_storage::{TurnRepository, TurnMessageRepository, ModelRequestRepository, ...}` (import tại `service.rs:36-40`) thay vì `SessionReader`/`TurnRepository` port.
- Không có ranh giới `agent::execution::internal::...` vì chưa có module nội bộ.

## 5.21 Test architecture & Architecture gates (§32)

| Yêu cầu | Hiện tại | Đánh giá |
|---|---|---|
| Local test trong từng module (`core/agent/src/tests/`) | Test nằm ở `crates/*/tests/` và `#[cfg(test)]` nội bộ | ⚠️ Khác vị trí nhưng có |
| `tests/integration/` | Không có; integration nằm trong crate tests | ❌ |
| `tests/e2e/` | `wind-app/tests/g04_e2e.rs`, `apps/cli/tests/g03_cli.rs`... | ⚠️ Khác vị trí |
| `tests/architecture/dependency_direction.rs` | Không có; chỉ có `wind-cli deps check` đọc `cargo metadata` + `tests/architecture/*.json` fixture | ⚠️ Một phần |
| `forbidden_imports.rs` | Có dạng source-pattern test trong `wind-contracts`, `wind-app`, `apps/cli` | ⚠️ Cục bộ |
| `module_boundaries.rs`, `file_size.rs`, `public_surface.rs`, `cyclic_dependencies.rs` | **Không tồn tại** | ❌ |
| CI gate | `.github/workflows/ci.yml` chạy 24 job; `ci-dependency` + `ci-rust-test` là blocking | ✅ Nền tảng tốt |

Điểm mạnh: đã có ý tưởng "architecture as code" từ G01 (DEP-001..004, fixture valid/violation). Điểm thiếu: chưa nâng thành bộ test Rust trong repo như §32 (file size, cyclic, public surface).

## 5.22 G04 compatibility suite (§33)

10 invariant phải freeze trước refactor. Trạng thái thực tế:

| # | Invariant | Test hiện có | Trạng thái |
|---|---|---|---|
| 1 | terminal state cannot resurrect | `terminal_turn_cannot_be_resurrected` | ✅ |
| 2 | reasoning stream counts as activity | provider unit tests (`reasoning_content_alias_is_forwarded_and_counts_as_activity`) | ✅ |
| 3 | reasoning-only is not completion | `g04_stabilization.rs` | ✅ |
| 4 | truncated output is not completion | `truncated_completion_is_not_treated_as_final_answer` | ✅ |
| 5 | single terminal gateway event | `gateway_pipeline.rs` | ✅ |
| 6 | stale tool transition emits no terminal event | implementation có `changed`; **race chưa có unit test** (gap B04 ghi nhận) | ⚠️ Thiếu test |
| 7 | cancelled request cannot complete | có cancellation path + reconcile interrupted; chưa thấy test E2E riêng cho "cancel thắng complete" | ⚠️ Cần xác nhận/ bổ sung |
| 8 | protected path cannot mutate | `wind-workspace/tests/path_authority.rs` + benchmark 0 violation | ✅ |
| 9 | verification feedback contains actionable evidence | `verification_failure_feedback_includes_command_output` | ✅ |
| 10 | valid completion terminates execution | `coding_turn_emits_turn_completed_once_after_verification` | ✅ |

→ **8/10 đạt chắc chắn, 2/10 cần bổ sung test trước khi refactor** (đúng tinh thần M0).

## 5.23 Benchmark gate (§34, §35)

- ✅ Có harness thật: `artifacts/g04-stabilization/` (6 task A-BUG/A-FEAT, hidden grader, protected files), script `scripts/benchmark_kira_api.py`.
- ✅ Baseline compatibility `390 passed / 0 failed / 1 ignored` khớp target.
- ⚠️ Chưa có job CI tự động chạy G04 coding benchmark sau merge (hiện là quy trình thủ công có artifacts).
- ✅ §35 đúng chỗ đau: hai vùng `agent/execution` + `agent/termination` + `completion` hiện là `service.rs` + `coding.rs` — sau refactor sẽ tối ưu ở đó (tool economy, duplicate avoidance, early completion). Số liệu duplicate 19 vs 7 của OpenCode chứng minh đây là đòn bẩy chính.

## 5.24 Mapping hiện tại → Core V2 (§36) — kiểm chứng từng dòng

| Hiện tại | Core V2 | Tồn tại? | Ghi chú |
|---|---|:--:|---|
| `wind-domain` | phân về `core/<module>/domain` | ✅ | 1.736 LOC, sẽ bị chia nhỏ |
| `wind-contracts` | phân về module owner | ✅ | 4.401 LOC; kernel + DTO + events + schemas phải tách |
| `wind-session-runtime` | `core/session` | ✅ | 953 LOC |
| `wind-agent-runtime` | `core/agent` | ✅ | 3.201 LOC, refactor nội bộ lớn nhất |
| `wind-model-gateway` | `core/model` | ✅ | 2.547 LOC |
| `wind-model-catalog` | `core/model/catalog` | ✅ | 502 LOC |
| `wind-providers` | `adapters/providers` | ✅ | 1.922 LOC |
| `wind-context-core` | `core/context` | ✅ | 292 LOC |
| `wind-instruction-runtime` | `core/context/instruction` | ✅ | 149 LOC |
| `wind-tool-runtime` | `core/tooling` + `adapters/tools` | ✅ | 5.527 LOC |
| `wind-policy` | `core/security/policy` | ✅ | 511 LOC |
| `wind-approval` | `core/security/approval` | ✅ | 661 LOC |
| `wind-sandbox` | `core/security/sandbox` + platform | ✅ | 619 LOC |
| `wind-workspace` | `core/workspace` | ✅ | 1.569 LOC |
| `wind-memory-core` | `core/memory` | ❌ | **Không tồn tại trong repo** |
| `wind-storage` | `platform/database` + persistence adapters | ✅ | 6.671 LOC |
| `wind-event-runtime` | `platform/messaging` | ✅ | 571 LOC |
| `wind-command-runtime` | module application/facade | ✅ | 269 LOC |
| `wind-secrets` | `adapters/secrets` | ✅ | 650 LOC |
| `wind-observability` | `platform/observability` | ✅ | 714 LOC |
| `wind-config` | `platform/configuration` | ✅ | 2.248 LOC |
| `wind-app` | `runtime/composition` | ✅ | 5.836 LOC |
| `apps/cli` | giữ delivery layer | ✅ | 4.824 LOC |
| **wind-artifacts** | **(không có trong bảng mapping)** | ✅ | 709 LOC — tài liệu đích thiếu dòng này |
| **wind-task-runtime** | (được nhắc trong `docs/13` nhưng không tồn tại) | ❌ | docs drift |

→ Mapping đúng về chức năng, nhưng **2 lỗi tài liệu** cần sửa: `wind-memory-core` không tồn tại; `wind-artifacts` chưa được map vào đâu (gợi ý: `platform/filesystem` hoặc `adapters/filesystem` vì atomic write + orphan reconciliation).

## 5.25 AI Navigation Model (§41) — thử trả lời câu hỏi mẫu với layout hiện tại

| Câu hỏi của AI | Core V2 trả lời | Layout hiện tại phải đọc | Số crate |
|---|---|---|---|
| "Agent timeout?" | `core/agent/termination` | `wind-agent-runtime/service.rs` + `wind-contracts/model.rs` (RequestTimeouts) + `wind-model-gateway/service.rs` | 3 |
| "Agent keeps calling same tool?" | `core/agent/execution` + `termination` | `wind-agent-runtime/coding.rs` + `service.rs` + budget trong `types.rs` | 1–2 |
| "Reasoning stream timeout?" | `core/model/streaming` | `wind-providers/openrouter.rs` + `wind-model-gateway/assembler.rs`/`service.rs` | 2 |
| "Google response parsing bug?" | `adapters/providers/google` | **Không có adapter Google** | — |
| "Session resume bug?" | `core/session/recovery` | `wind-session-runtime/service.rs` + `wind-app/recovery.rs` + `wind-storage/repository.rs` | 3 |
| "SQLite corruption?" | `platform/database` | `wind-storage/{bootstrap,migration,writer,...}` | 1 ✅ |
| "Protected file violation?" | `core/security` + `adapters/tools/filesystem` | `wind-policy` + `wind-tool-runtime/pipeline.rs` + `wind-workspace/handle.rs` | 3 |
| "Wrong history/context?" | `core/context` | `wind-context-core/lib.rs?` + `wind-app/chat_handler.rs` + agent service | 3 |

→ Hiện tại AI phải đọc **trung bình 2–3 crate cho mỗi câu hỏi**, cộng thêm `wind-contracts` gần như luôn phải mở. Mục tiêu §41 yêu cầu 1–2. **Chưa đạt, nhưng khoảng cách trung bình thấp** — chủ yếu do thiếu kernel/ports và naming kém chỉ dẫn.

## 5.26 Definition of Done §42 — checklist đối chiếu

| Điều kiện Core V2 | Trạng thái |
|---|---|
| AI định vị capability từ tên folder | ⚠️ Một phần (`wind-storage`→SQLite rõ; `wind-agent-runtime`→agent rõ; nhưng `wind-contracts`, `wind-app`, `wind-event-runtime` mơ hồ) |
| Feature core không chia qua >3 top-level areas | ❌ (completion: agent + contracts + gateway; context: context-core + instruction + agent + app) |
| Không còn god-service >1000 LOC | ❌ (6 file vi phạm) |
| Core không import SQLite/Reqwest/Tauri/Clap | ⚠️ (source sạch, nhưng `wind-tool-runtime`/`wind-app` có rusqlite ở dev-deps; `windows-sys` nằm trong capability crate; reqwest chỉ ở providers; Clap chỉ ở CLI) |
| Provider implementation không lọt vào Agent | ⚠️ (agent không import providers trực tiếp, nhưng import gateway; gateway lại import providers — provider **có** lọt vào tầng model core dưới dạng dependency) |
| Repository không sở hữu business transition rules | ❌ (`WHERE state IN ('CREATED','RUNNING')` nằm trong `wind-storage/repository.rs`) |
| Turn state single authority | ⚠️ (`wind-domain/state.rs` là vocabulary; nhưng update đi qua repository, chưa có state machine gate) |
| Stream terminal event single authority | ✅ (gateway commitment, B05 fixed + test) |
| Tool transition idempotent semantics | ✅ (changed flag) — thiếu race test |
| G04 invariant suite PASS | ⚠️ 8/10 chắc chắn |
| 390 regression tests không giảm | ✅ (390 pass hiện tại) |
| Benchmark safety không regression | ✅ (0 protected violations) |
| Architecture dependency tests PASS | ⚠️ (CLI metadata checker PASS; chưa có bộ test §32) |
| Compatibility crates được xóa | ❌ (chưa bắt đầu migration) |
| README/ARCHITECTURE từng module đầy đủ | ❌ (0 file README/ARCHITECTURE cấp module) |

**Tổng kết DoD: ~4/15 đạt, 7/15 một phần, 4/15 chưa.**

---

# 6. BẢNG ĐIỂM TỔNG HỢP

| Khu vực (theo tài liệu đích) | Trạng thái | Ghi chú ngắn |
|---|:--:|---|
| §2 Kiểu kiến trúc / §39 số crate | ❌ 20% | 23 → cần 12–15; chưa có vùng core/adapter/platform |
| §3–4 Cấu trúc repo | ❌ 15% | Chưa có `core/ adapters/ platform/ runtime/ intelligence/` |
| §5 Kernel | ❌ 25% | Khái niệm có, nhà riêng không có; domain lẫn business |
| §6–9 Agent Core / pipeline / completion / state | ⚠️ 45% | Behavior đúng và đã test; cấu trúc 1 file/service |
| §10 Session | ⚠️ 60% | Lifecycle có; recovery sai owner; thiếu compaction |
| §11 Model Core | ⚠️ 50% | Streaming/commitment đúng; routing chưa tách; mode core→adapter |
| §12 Providers | ⚠️ 25% | 1/10 adapter; chưa chia namespace |
| §13 Context | ⚠️ 40% | 2 crate nhỏ đúng hướng gom; thiếu provenance/selection/budget |
| §14–15 Tooling | ⚠️ 55% | Transition semantics đạt; file quá lớn; tools chưa tách adapter |
| §16 Security | ⚠️ 55% | 3 crate cần gom; safety mạnh |
| §17 Workspace | ⚠️ 40% | Authority tốt; thiếu git/worktree/checkpoint |
| §18 Memory | ❌ 0% | Không tồn tại |
| §19–20 Persistence/Transaction | ⚠️ 40% | Trộn DB+domain; 2 god repository; API partial semantic |
| §21 Messaging | ⚠️ 45% | Hạ tầng có; event definition sai chỗ |
| §22–23 Composition/WindRuntime | ⚠️ 40% | Wiring đúng nhưng expose internals; chưa tách runtime/* |
| §24 CLI | ✅ 80% | Đúng delivery layer, có gate dependency |
| §25 Desktop/Web/Daemon | ❌ 0% | Chưa có |
| §26 Intelligence | ⚠️ 15% | Chỉ protocol fixture + authority boundary docs |
| §27–28 Naming & file size | ❌ 20% | 6 god file; nhiều service/types.rs |
| §29–30 README & public surface | ❌ 10% | Không README module; mọi thứ pub |
| §31 Cross-module | ⚠️ 35% | Crate boundary có; port boundary chưa |
| §32–33 Test & invariant suite | ⚠️ 65% | 390 test rất tốt; thiếu architecture tests + 2 invariant |
| §34–35 Benchmark & optimization | ✅ 70% | Harness + evidence tốt; chưa CI-gate; vùng tối ưu chưa tách |
| §36 Mapping | ⚠️ 90% | 2 lỗi tài liệu (memory, artifacts) |
| §42 DoD | ⚠️ 30% | 4 đạt / 7 một phần / 4 chưa |

**Tổng thể: ~40% Core V2. Runtime correctness ~90%, structural/ownership ~25–30%.**

---

# 7. ĐIỂM MẠNH BẮT BUỘC BẢO TOÀN

Bất kỳ refactor nào cũng không được đánh rơi các tài sản sau:

1. **390 regression test xanh** + clippy `-D warnings` + fmt check — baseline bất khả xâm phạm.
2. **G04 invariant behavior**: completion classification, terminal immutability, single terminal event, tool transition `changed`, verification evidence, path authority.
3. **Protected-file safety 0 violation** — lợi thế cạnh tranh đã đo được trước OpenCode.
4. **Semantic transaction** `start_running_if_nonterminal` — ví dụ mẫu cho §20; chỉ di chuyển owner, không viết lại semantics.
5. **Deterministic test infrastructure**: `scripted.rs` provider, fake clock, fixture IDs — cho phép test agent loop offline.
6. **Dependency gate hiện có** (`wind-cli deps check` + fixture violation) — mở rộng thành bộ test §32 thay vì thay thế.
7. **Event envelope + schema versioning + contract tests** — nền tảng để module hóa event mà không phá protocol.
8. **CI blocking 24 job** — kỷ luật đã có; chỉ cần thêm job architecture + benchmark.

---

# 8. RỦI RO & KHUYẾN NGHỊ MIGRATION

## 8.1 Rủi ro chính

| Rủi ro | Mức | Giảm thiểu |
|---|---|---|
| Refactor `wind-agent-runtime` làm đổi terminal semantics | Cao | M0 freeze toàn bộ §33 trước; refactor bằng di chuyển code nguyên khối rồi mới tách |
| Tách `wind-storage` thành platform + adapters làm hỏng transaction atomicity | Cao | Giữ API `start_running_if_nonterminal` nguyên semantics; chỉ chuyển file; test `transactions.rs` + `durable_runtime.rs` là lưới an toàn |
| Gom policy/approval/sandbox làm mất ranh giới sandbox | Trung bình | Giữ module con riêng trong `core/security`; giữ nguyên `windows_sandbox.rs` test confinement |
| Merge crate gây vòng lặp compile phụ thuộc | Trung bình | Theo đúng thứ tự M0→M11; đặt `pub(crate)` khi gộp; chạy `cargo tree` kiểm tra |
| Đổi tên file phá CI job path-specific | Thấp | CI hiện chạy theo package + test name; kiểm tra `g04-crash-recovery` filter tên test khi đổi |

## 8.2 Thứ tự migration khuyến nghị (tinh chỉnh từ §37)

| Wave | Nội dung | Điều kiện thoát |
|---|---|---|
| **M0** | Freeze invariants: bổ sung test cho #6 (stale tool transition race) và #7 (cancelled cannot complete) + tạo `tests/architecture/file_size.rs` tracking 6 god-file hiện tại bằng danh sách nợ có ngày hết hạn | 10/10 invariant xanh |
| **M1** | Tạo `core/kernel` = tách phần thuần từ `wind-domain` (ids/time/error/result) + `wind-contracts` (CancelToken, event metadata); `wind-domain` giữ business states | Kernel <500 LOC, compile toàn workspace |
| **M2** | Refactor nội bộ `wind-agent-runtime`: tách `domain/`, `execution/`, `completion/`, `termination/`, `verification/`, `cancellation/`, `ports/` — **di chuyển code, không sửa logic** | service.rs biến mất; không file nào >700 LOC; test nguyên trạng |
| **M3–M7** | Tạo lần lượt `core/agent`, `core/model`, `core/context`, `core/session`, `core/tooling` bằng compatibility bridge (`pub use`) | Crate cũ chỉ còn re-export |
| **M8–M10** | `core/security` (gom 3 crate), di chuyển adapters/platform (providers→adapters, storage→platform+adapters, event→platform, config/observability→platform), thu nhỏ wind-app thành composition | Dependency graph khớp §40 |
| **M11** | Xóa compatibility crates | 12–15 workspace members |
| **M12** | Tối ưu loop/latency tại `core/agent/{execution,termination,completion}` | Duplicate calls giảm; wall time tiến gần 97,8 s |

## 8.3 Bổ sung tài liệu cần sửa ngay (không cần chờ refactor)

1. `windagent_target_architecture.md §36`: sửa dòng `wind-memory-core` (không tồn tại) và bổ sung `wind-artifacts`.
2. Thêm mục mới "Memory là greenfield, không phải migration".
3. `docs/13-dependency-model.md`: xóa `wind-task-runtime` (không tồn tại trong workspace).
4. Tạo `WIND.md` ở root (target §4 dự kiến có, hiện thiếu).

---

# 9. KẾT LUẬN

1. **Core V2 là hướng đi phù hợp** với giai đoạn sau G04: vấn đề hiện tại không còn là "agent có hoạt động đúng không" (đã đúng, có bằng chứng benchmark) mà là "AI/người sửa tiếp có tìm đúng chỗ không, invariant có bị phá khi mở rộng không" — đúng hai câu hỏi mà Core V2 nhắm vào.

2. **Refactor này là tái cấu trúc, không phải viết lại.** 90% code sẽ di chuyển gần như nguyên trạng. Không có hành vi nào trong tài liệu đích mâu thuẫn với code hiện tại; ngược lại nhiều bug B01–B07 đã được sửa đúng theo tinh thần §8, §15, §20.

3. **Ba việc giá trị nhất, làm trước và độc lập với refactor:**
   - Bổ sung 2 invariant test còn thiếu (stale tool transition race, cancelled cannot complete) — M0.
   - Tách `core/kernel` — M1 (rủi ro thấp, lợi ích định vị cao).
   - Chia nhỏ `wind-agent-runtime/src/service.rs` theo module — M2 (giảm god-file lớn nhất về mặt "AI đọc code").

4. **Hai điều tài liệu đích cần điều chỉnh để khớp thực tế:** memory là greenfield (không phải `wind-memory-core` di chuyển), và `wind-artifacts` cần một đích đến trong mapping.

5. **Điều kiện thành công đo được** đã có sẵn từ chính repo: 390 test, 10 invariant G04, benchmark 6 task với hidden grader, dependency checker. Core V2 nên được nghiệm thu bằng cách chạy đúng các thứ này sau mỗi wave — không cần KPI mới.

---

# PHỤ LỤC A — Bảng LOC đầy đủ theo file lớn nhất

| File | LOC |
|---|---:|
| `wind-storage/src/repository.rs` | 2.345 |
| `wind-agent-runtime/src/service.rs` | 1.561 |
| `wind-storage/src/tool_repository.rs` | 1.329 |
| `wind-tool-runtime/src/pipeline.rs` | 1.247 |
| `wind-tool-runtime/src/process.rs` | 1.188 |
| `wind-contracts/src/model.rs` | 1.117 |
| `wind-model-gateway/src/service.rs` | 917 |
| `wind-providers/src/openrouter.rs` | 840 |
| `wind-app/src/runtime.rs` | 779 |
| `wind-agent-runtime/src/coding.rs` | 676 |
| `apps/cli/src/commands/chat.rs` | 665 |
| `wind-providers/src/scripted.rs` | 696 |
| `wind-config/src/provider.rs` | 680 |
| `wind-config/src/loader.rs` | 559 |

# PHỤ LỤC B — Phân bố test theo crate

| Crate | # test | Crate | # test |
|---|---:|---|---:|
| wind-app | 59 | wind-observability | 10 |
| wind-contracts | 49 | wind-event-runtime | 9 |
| wind-storage | 42 | wind-sandbox | 7 |
| apps/cli | 38 | wind-policy | 7 |
| wind-tool-runtime | 32 | wind-approval | 6 |
| wind-model-gateway | 24 | wind-agent-runtime | 6 |
| wind-domain | 24 | wind-secrets | 5 |
| wind-providers | 22 | wind-model-catalog | 5 |
| wind-config | 20 | wind-context-core | 5 |
| wind-workspace | 13 | wind-artifacts | 5 |
| | | wind-instruction-runtime | 3 |

Tổng: **391 test attribute** → 390 pass, 1 ignored (live OpenRouter smoke).

# PHỤ LỤC C — Trạng thái 10 invariant G04 (§33)

```text
[✓] terminal state cannot resurrect
[✓] reasoning stream counts as activity
[✓] reasoning-only is not completion
[✓] truncated output is not completion
[✓] single terminal gateway event
[ ] stale tool transition emits no terminal event   ← implement đúng, thiếu race test
[?] cancelled request cannot complete               ← cần bổ sung test E2E xác nhận
[✓] protected path cannot mutate
[✓] verification feedback contains actionable evidence
[✓] valid completion terminates execution
```

# PHỤ LỤC D — Nguồn số liệu chính

- `windagent_target_architecture.md` — kiến trúc đích.
- `Cargo.toml` + 23 `Cargo.toml` crate — cấu trúc & phụ thuộc.
- `artifacts/g04-stabilization/01-baseline-tests.md` — 390/0/1.
- `artifacts/g04-stabilization/03-runtime-map.md` — seam invariants.
- `artifacts/g04-stabilization/04-bug-inventory.md` — B01–B08.
- `artifacts/g04-stabilization/10-performance-analysis.md` — benchmark.
- `.github/workflows/ci.yml`, `scripts/check-deps.ps1`, `tests/architecture/*` — architectural gates.
- Đo trực tiếp LOC/test toàn workspace ngày 2026-09-13.

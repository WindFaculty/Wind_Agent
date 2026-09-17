# Migration Ledger (P00 → P19)

Sổ theo dõi tiến độ refactor Core V2. Mỗi phase phải là một trạng thái hợp lệ:
`compile + test được + git bisect được`. Không big-bang, không đổi behavior trước P15.

Cột `Status`: `PENDING` / `IN_PROGRESS` / `DONE` / `BLOCKED`.
Cột `Validation`: gate đã chạy khi đóng phase.

## Bảng ledger

| Phase | Mục tiêu | Phạm vi chính | Status | Validation | Evidence |
|---|---|---|---|---|---|
| **P00** | Freeze runtime behavior | 2 race test + 4 tài liệu baseline | **DONE** | fmt, clippy, workspace test, G04 invariant suite | `tests`: `stale_tool_transition_...`, `cancelled_request_cannot_complete`; `docs/refactor/*` |
| P01 | Architecture guardrails & AI navigation | `tests/architecture/*`, `architecture-debt.toml`, `docs/architecture/ai-navigation.md` | **DONE** | fmt, clippy, workspace test (405/0/1), 11 arch tests PASS, `check-deps.ps1 -SelfTest` PASS | `architecture-debt.toml`; `crates/wind-architecture-tests`; `tests/architecture/*`; `docs/architecture/ai-navigation.md`; CI job `ci-architecture` |
| P02 | Extract `wind-kernel` | ids/error/time/cancellation/event primitives | **DONE** | kernel compile độc lập (10 unit + 3 purity), workspace test (408/0/1), check-deps 25 packages PASS, schema drift PASS | `core/kernel/wind-kernel`; `core/kernel/{README,ARCHITECTURE}.md`; compat shim `wind-domain`/`wind-contracts` |
| **P03** | Decompose agent runtime in-place | `wind-agent-runtime` → capability layout, xoá `service.rs`/`types.rs`, tách `coding.rs` | **DONE** | fmt, clippy, workspace test (417/0/1), 11 arch tests PASS; max production file 512 LOC | `crates/wind-agent-runtime/src/{facade,domain,execution,completion,termination,verification,recovery,cancellation,ports}`; `tests/completion.rs`; `README.md`; `ARCHITECTURE.md`; debt entries P03 đã xoá |
| P04 | Create `core/wind-agent` | ports + `TurnStateMachine::transition`, compat bridge | **DONE** | `cargo tree -p wind-agent` chỉ domain/contracts; 5 state-machine test; workspace test (422/0/1); 11 arch tests PASS | `core/agent/wind-agent/**`; `crates/wind-agent-runtime/{src/adapters,src/compat.rs}`; `tests/turn_state_machine.rs` |
| **P05** | Build `core/wind-model` | gateway + catalog + model domain, `ProviderPort` | **DONE** | fmt, clippy, workspace test (430/0/1), 11 arch tests PASS, `check-deps -SelfTest` PASS, stream invariants 4/4, file-size debt P05 = 0 | `core/model/wind-model/**`; bridges `wind-model-gateway`/`wind-model-catalog`/`wind-contracts::{model,dto}`; `tests/stream_invariants.rs`; ledger §P05 |
| **P06** | Refactor Tooling | tool semantics vs execution; `pipeline.rs` xoá, `process.rs` tách; `core/tooling` + `platform/process` | **DONE** | fmt, clippy, workspace test (442/0/1), 11 arch tests PASS, `check-deps -SelfTest` PASS (29 packages), tool core không `windows-sys`, stale transition race PASS | `core/tooling/wind-tooling/**`; `platform/wind-platform/**`; `crates/wind-tool-runtime/src/pipeline/**`; bridges `wind-contracts::{tool,dto}`, `wind-domain::state` |
| **P07** | Session Core | session lifecycle + recovery về `core/session` | **DONE** | fmt, clippy, workspace test, 11 arch tests PASS, `check-deps -SelfTest` PASS (30 packages), session recovery rời `wind-app` | `core/session/wind-session/**`; bridge `crates/wind-session-runtime`; `tests/{lifecycle,recovery}.rs` |
| **P08** | Context Core | `wind-context-core` + `wind-instruction-runtime` → `core/context` | **DONE** | fmt, clippy, workspace test, 11 arch tests PASS, `check-deps -SelfTest` PASS (31 packages), compat-only bridges; Agent chỉ dùng `ContextPort` | `core/context/wind-context/**`; bridges `wind-context-core`/`wind-instruction-runtime`; `tests/context_assembly.rs` |
| **P09** | Security + Workspace | policy/approval/sandbox → `core/security`; workspace authority → `core/workspace`; Win32 mechanics → `wind-platform` | **DONE** | fmt, clippy, workspace test (459/0/1), 11 arch tests PASS, `check-deps -SelfTest` PASS (33 packages), protected violation = 0, security core không `windows-sys` | `core/security/wind-security/**`; `core/workspace/wind-workspace/**`; `platform/wind-platform/src/{filesystem,os}/**`; bridges `wind-policy`/`wind-approval`/`wind-sandbox`; ledger §P09 |
| P10 | Split persistence & platform | DB mechanics → `platform/database`; persistence adapters → `adapters/wind-adapters`; event bus → `platform/messaging`; artifacts Win32 probe → platform | **DONE** | fmt, clippy, workspace test (459/0/1), 11 arch tests PASS, `check-deps -SelfTest` PASS (33 packages), atomicity + crash recovery + G04 invariants PASS | `platform/wind-platform/src/database/**`; `platform/wind-platform/src/messaging/**`; `adapters/wind-adapters/**`; bridge `crates/wind-storage`; `crates/wind-config/src/provider/**`; `crates/wind-storage/tests/storage_handle.rs` |
| P11 | Dissolve `wind-contracts` | phân loại symbol về capability owner | **DONE** | fmt, clippy, workspace test (465/0/1), 11 arch tests PASS, `check-deps -SelfTest` PASS, schema drift PASS, Agent không còn import `wind-contracts` | `protocol/wind-protocol/**`; `crates/wind-fixtures/**`; `core/security/wind-security/src/{policy,approval}/contract.rs`; `core/tooling/wind-tooling/src/domain/tool_execution.rs`; `core/agent/wind-agent/src/domain/verification.rs`; `core/model/wind-model/src/schema.rs`; bridge `crates/wind-contracts` (re-export only) |
| **P12** | Build `wind-runtime` composition root | thu nhỏ `wind-app`, facade-only public API | **DONE** | fmt, clippy, workspace test (467/0/1), 11 arch tests PASS, `check-deps.ps1 -SelfTest` PASS (36 packages), CLI chỉ phụ thuộc `wind-runtime` | `runtime/wind-runtime/**`; bridge `crates/wind-app`; `apps/cli` facade-only; tests chuyển về `runtime/wind-runtime/tests/` |
| **P13** | Remove compatibility crates | xoá legacy re-export crate | **DONE** | fmt, clippy, workspace test (458/0/2), 11 arch tests PASS, `check-deps.ps1 -SelfTest` PASS (15 packages), architecture debt = 0 | `core/*/src/{domain,ports}/**`; `adapters/wind-adapters/src/{providers,tools,filesystem,secrets,agent,messaging}`; `platform/wind-platform/src/{configuration,observability}`; `core/kernel/wind-kernel/tests/domain_contract.rs`; `runtime/wind-runtime/src/composition/**` |
| **P14** | AI navigation acceptance | gate `tests/architecture/ai_navigation.rs` + đo locality 8 case | **DONE** | 5 test P14 PASS; 243 routing target resolve; 8/8 case trong budget (files ≤6, context ≤2000 LOC) | `tests/architecture/ai_navigation.rs`; `docs/architecture/ai-navigation.md` §4.1; `tests/architecture/README.md` |
| **P15** | Agent loop & latency optimization | duplicate detection, loop detector, early completion, tool economy, benchmark metrics | **DONE** | fmt, clippy (`-D warnings`), workspace test (482/0/2), 11 arch tests PASS, `check-deps -SelfTest` PASS, 5 P15 acceptance test PASS, offline harness dry-run trả `duplicate_calls_{proposed,suppressed}`/`loop_signals` | `core/agent/wind-agent/src/{domain/loop_policy.rs,execution/duplicate_calls.rs,execution/tool_economy.rs,termination/loop_detector.rs}`; `execution/{execution_loop,tool_step}.rs`; `runtime/wind-runtime/tests/p15_optimization.rs`; `scripts/kira_agent_benchmark.py`; `docs/refactor/optimization-p15.md` |
| **P16** | Context evidence foundation | evidence/provenance vocabulary, semantic `ContextUnit`, task-scoped `WorkingSet`, `ContextPort` expansion, ToolEconomy → observations bridge | **DONE** | fmt, clippy (`-D warnings`), workspace test (520/0/2), arch suite PASS, `wind deps check` PASS (15 packages), P15 acceptance 5/5 PASS, `evidence_foundation` 7/7 PASS | `core/context/wind-context/src/{evidence/*,history/unit.rs,working_set.rs,agent_phase.rs,context_builder.rs}`; `core/agent/wind-agent/src/{ports/context_port.rs,execution/{execution_context,execution_loop,tool_economy,execute_turn}.rs}`; `adapters/wind-adapters/src/agent/context.rs`; `core/context/wind-context/tests/evidence_foundation.rs`; `adapters/wind-adapters/tests/context_evidence.rs` |
| **P17** | Code Intelligence L1/L2 | `wind-code-intelligence` domain (records/graph/query/ranking/snapshot/language), Tree-sitter Rust parser, relation resolution, incremental index by content hash, `.wind/intelligence/` persistence, README-first docs facts | **DONE** | fmt, clippy (`-D warnings`), workspace test, arch suite PASS, `wind deps check` PASS (16 packages), `code_index_rust` 5/5 PASS, `code_index_incremental` 7/7 PASS, P14 routing 8/8 unchanged | `core/intelligence/{README,ARCHITECTURE}.md`; `core/intelligence/wind-code-intelligence/**`; `adapters/wind-adapters/src/intelligence/{workspace,parser,index,persistence}/**`; `adapters/wind-adapters/tests/code_index_{rust,incremental}.rs`; `tests/architecture/ai_navigation.rs`; `docs/architecture/ai-navigation.md` |
| **P18** | L3 Architecture + Context Planner | `wind-context/src/planner/` (task/intent/scope/risk/plan/architecture/inference), deterministic L3 derivation + idf routing, LLM interpretation gate, conflict resolution, adapter `ArchitectureFacts` mapping, docs facts routing rows + invariants | **DONE** | fmt, clippy (`-D warnings`), workspace test (599/0/2), arch suite PASS, `check-deps.ps1 -SelfTest` PASS (16 packages), `context_planner` 8/8 PASS, `planner_routing` P14 8/8 PASS | `core/context/wind-context/src/planner/**`; `core/context/wind-context/tests/context_planner.rs`; `adapters/wind-adapters/src/intelligence/architecture.rs`; `adapters/wind-adapters/tests/planner_routing.rs`; `core/intelligence/wind-code-intelligence/src/domain/records.rs` (routing rows/invariants); `adapters/wind-adapters/src/intelligence/{parser/markdown.rs,persistence/}` (schema v2) |

## P00 deliverables (đã hoàn thành)

1. **P00.1** — `docs/refactor/baseline.md`, `invariants.md`, `migration-ledger.md`, `architecture-debt.md`.
2. **P00.2** — `stale_tool_transition_does_not_publish_a_second_terminal_event`
   trong `crates/wind-tool-runtime/tests/tool_pipeline.rs`.
3. **P00.3** — `cancelled_request_cannot_complete`
   trong `crates/wind-app/tests/g04_stabilization.rs`.
4. **P00.4** — benchmark baseline đóng băng tại `docs/refactor/baseline.md` §4.

## P00 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 392 passed / 0 failed / 1 ignored |
| G3 | 10/10 G04 invariants PASS | PASS (2 invariant mới có race test) |
| G4 | `scripts/check-deps.ps1 -SelfTest` | **FAIL 6 vi phạm pre-existing** (xem `architecture-debt.md` §3.1); P00 không tạo thêm vi phạm |
| G6 | protected-file violation = 0 | giữ nguyên (không đổi code runtime) |

Ghi chú: G4 fail không do P00. P00 chỉ thêm test + tài liệu, không sửa `Cargo.toml`.
Migration vẫn được phép tiếp tục vì đây là debt G04 đã được ghi nhận và P01 sẽ dựng
allowlist; nếu không xử lý ở P01 thì **STOP** trước P02.

Nếu P00 không đạt G0–G3: **STOP MIGRATION** (không bắt đầu P01).

## P01 deliverables (đã hoàn thành)

1. **Debt allowlist** — `architecture-debt.toml`:
   - `dependency_debt` (7 entry): `wind-agent-runtime -> wind-workspace`,
     `wind-app -> {approval, policy, sandbox, tool-runtime, rusqlite}`,
     `wind-tool-runtime -> rusqlite` (dev);
   - `forbidden_import_debt` (5 entry): `windows_sys::` trong
     `wind-workspace`, `wind-artifacts`, `wind-tool-runtime`, `wind-secrets`,
     `wind-sandbox`;
   - `file_size_debt` (12 entry): 6 file >1000 LOC + 6 file trong vùng 701–1000
     (đo bằng `str::lines()`; baseline là trần, file chỉ được nhỏ đi);
   - `module_boundary_debt` (6 entry): `service.rs`/`types.rs` chờ P03/P05/P07/P09.
2. **Sáu suite kiến trúc** — `tests/architecture/{dependency_direction,forbidden_imports,cyclic_dependencies,file_size,module_boundaries,public_surface}.rs`,
   đăng ký qua crate dev-only `crates/wind-architecture-tests` (11 test) nên
   `cargo test --workspace` và CI job `ci-architecture` chạy chúng.
3. **Checker nâng cấp** — `wind deps check --debt architecture-debt.toml`:
   existing violation = debt (pass), new violation = fail, cycle/missing policy
   không bao giờ được allowlist, stale entry bị báo để buộc dọn.
   Schema version phải là `1`; mọi entry bắt buộc có `reason` không rỗng và
   `remove_by_phase` hợp lệ trong `P00`–`P15`.
   Toàn bộ crate `wind-*` (24 member) giờ đều có policy, hết lỗ hổng crate mới
   không bị kiểm tra.
4. **AI Navigation Contract** — `docs/architecture/ai-navigation.md`: budget,
   routing table, capability map baseline → target, 8 acceptance case cho P14.
5. **CI** — job `ci-architecture` mới; `ci-dependency` và
   `scripts/check-deps.ps1` dùng debt allowlist; self-test fixture vẫn phải fail.

## P01 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 405 passed / 0 failed / 1 ignored (392 baseline + 11 arch + 2 debt-schema test) |
| G3 | 10/10 G04 invariants PASS | PASS (không đổi runtime) |
| G4 | `scripts/check-deps.ps1 -SelfTest` | **PASS** (trước P01: FAIL 6 vi phạm; nay 7 vi phạm pre-existing được allowlist theo phase) |
| G5 | Architecture test infrastructure | `cargo test -p wind-architecture-tests` PASS (11 test) |
| G6 | protected-file violation = 0 | giữ nguyên (không đổi code runtime) |

Từ P01 trở đi: **vi phạm kiến trúc mới = FAIL**, debt cũ chỉ pass khi có entry
kèm `remove_by_phase`; entry stale cũng FAIL để buộc allowlist co lại mỗi phase.
P02 có thể bắt đầu.

## P02 deliverables (đã hoàn thành)

1. **`core/kernel/wind-kernel`** (member 25, target layout đầu tiên chuyển vào
   `core/`):
   - `src/identity.rs` — toàn bộ typed IDs + `IdError` + `ID_SPECS`;
   - `src/error.rs` — `ErrorCategory`, `ErrorCode`, `DomainError`,
     `InternalErrorKind`, `RuntimeError`, `Result`;
   - `src/time.rs` — `Timestamp`, `Clock`, `SystemClock`;
   - `src/cancellation.rs` — `CancellationToken` (compat name `CancelToken`) và
     `CancellationReason`;
   - `src/event.rs` — `EventMetadata` dùng chung ID/correlation/timestamp, không
     chứa payload hoặc semantics thuộc capability.
2. **Compatibility bridge** — `wind-domain` (`ids`/`error`/`value`) và
   `wind-contracts::ports::{Clock, SystemClock}` re-export tường minh từ kernel;
   `wind-contracts::model::CancelToken` là wrapper giữ nguyên
   `check() -> Result<(), ProviderError>`. Caller cũ không đổi import/API.
3. **Kernel purity gate** — `core/kernel/wind-kernel/tests/kernel_purity.rs`:
   dependency allowlist, public-surface allowlist (thêm item phải review), cấm
   business concept + infrastructure API.
4. **Architecture policy** — thêm `wind-kernel` vào `POLICIES`; `wind-domain`
   chỉ được trỏ tới kernel; `wind-contracts` chỉ kernel + domain. Crate-local
   dependency tests của `wind-domain`/`wind-contracts` cập nhật theo.
5. **Docs** — `core/kernel/README.md` (routing table) + `ARCHITECTURE.md`.
   Public-surface gate kiểm tra hai chiều: không cho item lạ và không cho item
   bắt buộc biến mất.

## P02 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 410 passed / 0 failed / 1 ignored (405 P01 + 3 purity + 2 primitive contract test; 10 unit test chuyển nguyên từ domain/contracts) |
| G3 | 10/10 G04 invariants PASS | PASS (không đổi runtime) |
| G4 | `scripts/check-deps.ps1 -SelfTest` | PASS (25 package; kernel policy mới; debt không đổi) |
| G5 | kernel compile độc lập | `cargo test -p wind-kernel` PASS (chỉ external serde/serde_json/thiserror/time) |
| G6 | kernel không chứa business concept | `kernel_purity` 3/3 PASS |
| G7 | compatibility imports PASS | workspace compile + 408 test PASS, `schema check` 6/6 PASS (schema không đổi) |

P03 có thể bắt đầu.

## P03 deliverables (đã hoàn thành)

1. **Capability layout nội bộ** — `crates/wind-agent-runtime/src/`:
   - `facade.rs` — `AgentRuntime` handle + turn/transcript operations;
   - `domain/{agent,turn,turn_state,budget}.rs` — vocabulary thuần;
   - `execution/{execute_turn,execution_context,model_step,response_commit,failure_commit,tool_step,execution_loop,transition}.rs`;
   - `completion/{completion_output,classifier,recovery_nudge}.rs`;
   - `termination/{termination_policy,stop_condition,timeout}.rs`;
   - `verification/{runner,plan}.rs`;
   - `recovery/reconciliation.rs`;
   - `cancellation/{registry,durable}.rs`;
   - `ports/tool_dispatch.rs`;
   - `events.rs` — macro event nội bộ dùng chung.
2. **God file exit**:
   - `service.rs` (1,612 LOC) và `types.rs` (180 LOC) đã xoá;
   - `coding.rs` (702 LOC) tách thành `execution/execution_loop.rs`,
     `execution/tool_step.rs`, `ports/tool_dispatch.rs`, `domain/budget.rs`;
   - `verification.rs` (440 LOC) tách thành `verification/{runner,plan}.rs`;
   - file production lớn nhất còn lại: `execution/execution_loop.rs` 512 LOC;
     mọi file agent < 700 LOC.
3. **State machine preparation** — `domain/turn_state.rs` (runnability +
   terminal state) và `execution/transition.rs` (`completion_action`,
   `failure_terminal_state`); repository CAS vẫn được dùng nguyên trạng.
4. **Public API không đổi** — mọi re-export ở `lib.rs` giữ nguyên
   (`AgentRuntime`, `TurnOutcome`, `CodingLoop`, `ToolDispatch`,
   `VerificationRunner`, ...); `cargo test -p wind-agent-runtime` PASS
   (6 verification + 7 completion test mới trong `tests/completion.rs` khoá I15).
5. **Debt allowlist co lại** — xoá 2 `file_size_debt`
   (`service.rs`, `coding.rs`) + 2 `module_boundary_debt`
   (`service.rs`, `types.rs`); stale-entry check PASS.
6. **Docs** — `crates/wind-agent-runtime/README.md` (bảng
   `IF YOU NEED TO CHANGE`) + `ARCHITECTURE.md` (authority + invariant map).
7. **Không tạo file rỗng** — `domain/strategy.rs`, `domain/turn_phase.rs`,
   `completion/reasoning_only.rs`, `completion/truncated.rs`,
   `termination/loop_detector.rs` không tạo vì baseline không có logic riêng
   (loop detector thuộc P15).

## P03 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 417 passed / 0 failed / 1 ignored (408 P02 + 2 unit test `wind-kernel::event` từ commit P02 + 7 `tests/completion.rs`) |
| G3 | 10/10 G04 invariants PASS | PASS (không đổi behavior; g04_stabilization + tool pipeline PASS) |
| G4 | `scripts/check-deps.ps1 -SelfTest` / dependency_direction | PASS (25 package; `wind-agent-runtime -> wind-workspace` vẫn là debt P04) |
| G5 | Architecture tests | `cargo test -p wind-architecture-tests` PASS (11 test; module_boundaries layer direction được kích hoạt cho `domain/`/`ports/`) |
| G6 | File-size exit | `service.rs` deleted; `coding.rs` split; max agent file 512 LOC (< 700) |
| G7 | Public behavior unchanged | workspace test + `cargo test -p wind-agent-runtime` PASS; re-export surface giữ nguyên |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live (`OPENROUTER_API_KEY`); P03 chỉ move/extract nên reference P00 vẫn áp dụng. Chạy lại khi có credential (đề xuất P04). |

P04 có thể bắt đầu.

## P04 deliverables (đã hoàn thành)

1. **`core/agent/wind-agent`** (member 26, target layout `core/agent/`):
   - `domain/{agent,turn,turn_state,budget}.rs` — vocabulary + `TurnStateMachine`
     (`TransitionIntent`, `TransitionResult { previous, current, changed }`);
   - `ports/{model_port,context_port,tool_port,turn_repository,session_reader,event_publisher,verifier_port}.rs`;
   - `execution/{execute_turn,execution_context,model_step,response_commit,failure_commit,tool_step,execution_loop,transition}.rs`;
   - `completion/`, `termination/`, `verification/`, `recovery/`, `cancellation/`, `facade.rs`, `events.rs`, `error.rs`.
2. **Ports thay concrete** — `AgentRuntime` giữ `Arc<dyn TurnRepository/SessionReader/EventPublisher/ModelPort/ContextPort>`;
   `CodingLoop` giữ `Arc<dyn ToolDispatch>` + `Option<Arc<dyn VerifierPort>>`;
   tool/verifier dùng `&dyn WorkspaceContext` opaque.
3. **State authority** — `TurnStateMachine::transition` là nơi duy nhất quyết
   định transition hợp lệ; `TurnRepository` port chỉ CAS
   (`StartRunning`/`PhaseIfRunning`/`Finish`); mọi terminal event chỉ khi
   `changed == true`.
4. **Dependency cut** — `cargo tree -p wind-agent` chỉ còn
   `wind-domain`, `wind-contracts`, `serde`, `serde_json`, `thiserror`, `tracing`;
   không `wind-storage`/`wind-model-gateway`/`wind-providers`/`wind-model-catalog`/`rusqlite`/`reqwest`.
5. **Compatibility bridge** — `crates/wind-agent-runtime` giữ API cũ
   (`AgentRuntime::new(storage, events, bus, ...)`, `create_turn(&WriteTx, ...)`,
   `cancel_turn_in_tx`, `CodingLoop`, `VerificationRunner`, `TurnCreation`,
   `TurnCancellation`) và chứa toàn bộ adapter cụ thể
   (`adapters/{repository,caller_tx,model,context,events,sessions}.rs`).
   Crash points `after_mutation`/`after_model_request`/`after_first_model_token`/`after_provider_completed`
   được giữ nguyên vị trí ở adapter; CLI crash-recovery suite PASS.
6. **Debt allowlist co lại** — xoá `wind-agent-runtime -> wind-workspace`
   (workspace handle chuyển về `wind-app::AgentWorkspace`; agent chỉ thấy port).
   Thêm policy `wind-agent` (chỉ domain/contracts) và cập nhật policy
   `wind-agent-runtime` (thêm `wind-agent`, bỏ `wind-secrets`).
7. **Docs** — `core/agent/wind-agent/{README,ARCHITECTURE}.md`;
   `crates/wind-agent-runtime/{README,ARCHITECTURE}.md` mô tả vai trò bridge.
8. **Benchmark enablement** — thêm `ModelRecord` `kira/glm-5.3-free`
   (`provider_model_id = "glm-5.3-free"`) vào catalog để chạy G04 benchmark
   bằng model free; limits lấy từ `GET /api/v1/models` ngày 2026-09-13
   (context 1,000,000 / output 128,000), pricing UNKNOWN (không suy diễn USD
   từ giá VND). Không đổi behavior của model/flash hiện hữu.

## P04 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 422 passed / 0 failed / 1 ignored (417 P03 + 5 `turn_state_machine`) |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + crash CLI suites) |
| G4 | dependency architecture | PASS (policy `wind-agent`; `check-deps` self-test; 11 arch tests) |
| G5 | `wind-agent` compile không cần storage/provider concrete | PASS (`cargo tree -p wind-agent` chỉ domain/contracts) |
| G6 | Agent tests PASS + compat crate PASS | PASS (`cargo test -p wind-agent`, `-p wind-agent-runtime`, `-p wind-app`) |
| G7 | Public behavior unchanged | PASS (compat API giữ nguyên; workspace 417 test cũ vẫn PASS) |
| G8 | G04 benchmark (major structural phase) | **PASS** — `scripts/kira_agent_benchmark.py` với model `kira/glm-5.3-free`: turn COMPLETED, verification PASSED, 93.2 s, 4 model calls, 2 tool calls (read_file 1, exec 2), 0 denied/failed, usage UNKNOWN (provider không trả usage). Free tier flaky (2 attempt đầu trả empty/504 — agent fail đúng theo I15, không silent-complete); benchmark enablement: thêm catalog entry `kira/glm-5.3-free`. Evidence: `artifacts/benchmarks/kira-wind-agent/{benchmark-output.jsonl,agent-summary.json,p04-run-report.md}`. |

P05 có thể bắt đầu.

## P05 deliverables (đã hoàn thành)

1. **`core/model/wind-model`** (member 27, target layout `core/model/`):
   - `domain/{capability,message,request,response,stream,error,cancel,provider,credential,pricing}.rs`
     — canonical model protocol (từ `wind-contracts::model`), message vocabulary
     (`ChatMessage`/`ContentBlock`/`ToolSchema` từ `wind-contracts::dto`) và
     multi-instance-ready contract (`ProviderId`, `ModelId`, `ProviderInstanceId`,
     `ProviderHealth`, `ModelPricing`, `CredentialReference`);
   - `catalog/{static_catalog,error}.rs` — từ `wind-model-catalog`;
   - `ports/{provider_port,credential_port}.rs` — `ProviderPort`
     (`AdapterRequest`/`StreamSink`/`SinkOutcome`) và `CredentialResolver`;
   - `routing/{instance,options,timeouts,backoff}.rs` — tách từ gateway;
   - `streaming/assembler.rs` — stream assembler + commitment;
   - `application/{gateway,attempt,config,error,limits,metrics}.rs` — gateway
     pipeline tách nhỏ (gateway 539 LOC, attempt 354 LOC).
2. **Dependency cut** — `cargo tree -p wind-model` chỉ còn `wind-kernel` +
   serde/serde_json/thiserror/tracing; không `wind-providers`, `wind-secrets`,
   `reqwest`, `tokio`, `rusqlite`.
3. **Provider inversion** — `wind-providers` implement
   `wind_model::ports::ProviderPort` (alias cũ `ProviderAdapter` được giữ);
   adapter dùng `CredentialMaterial` thay `SecretValue`; `wind-secrets` rời khỏi
   dependency của model core.
4. **Credential port** — `CredentialResolver` do composition root implement
   (`wind-app::SecretStoreCredentialResolver`) trên `LayeredSecretStore`; mapping
   lỗi giữ nguyên semantics (`NotFound` → AUTHENTICATION, `Backend` →
   PROVIDER_INTERNAL, ...).
5. **`IdKind`/`IdSource` về kernel** — `wind-kernel::identity` sở hữu; kernel
   purity allowlist được review; `wind-contracts::ports` re-export như P02.
6. **Compatibility bridge** — `wind-model-gateway`, `wind-model-catalog`,
   `wind-contracts::{model,dto}` chỉ còn re-export tường minh (không glob,
   không logic); caller cũ không phải sửa import.
7. **File-size exit** — `wind-model-gateway/src/service.rs` xoá;
   `wind-contracts/src/model.rs` còn bridge; `openrouter.rs` (897 → 272) tách
   `openrouter_{body,parse}.rs`; `scripted.rs` (731 → 307) tách
   `scripted_scenarios.rs`; mọi file production ≤ 700 LOC.
8. **Debt allowlist co lại** — xoá 4 `file_size_debt` (contracts/model.rs,
   gateway/service.rs, openrouter.rs, scripted.rs) + 1 `module_boundary_debt`
   (gateway/service.rs); stale-entry check PASS.
9. **Stream invariant tests** — `core/model/wind-model/tests/stream_invariants.rs`
   (4 test): reasoning counts as stream activity, exactly one terminal outcome
   (success + post-commitment failure), reasoning-only stays uncommitted.
10. **Docs** — `core/model/wind-model/{README,ARCHITECTURE}.md` (routing table +
    authority/invariant map).

## P05 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 430 passed / 0 failed / 1 ignored |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites) |
| G4 | dependency architecture | PASS (`scripts/check-deps.ps1 -SelfTest`: 27 package, self-test fixture rejected, không vi phạm mới; 11 arch tests PASS) |
| G5 | `wind-model` không import `wind-providers` | PASS (`cargo tree -p wind-model` chỉ kernel + serde stack) |
| G6 | stream invariants | PASS (`tests/stream_invariants.rs` 4/4 + `gateway_pipeline` 18/18 + parser unit tests) |
| G7 | existing OpenRouter behavior unchanged | PASS (`wind-providers` unit + matrix tests; gateway pipeline tests không đổi hành vi; schema drift PASS) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P05 chỉ move/extract/invert nên reference P00 vẫn áp dụng. Chạy khi có credential (đề xuất P06). |

P06 có thể bắt đầu.

## P06 deliverables (đã hoàn thành)

1. **`core/tooling/wind-tooling`** (member 28, target layout `core/tooling/`):
   - `domain/{tool,tool_call,tool_result}.rs` — `ToolDefinition`, `SideEffectClass`,
     `PolicyClass`, `ToolTimeoutPolicy`, `ToolOutputPolicy`, `ToolOperation`,
     canonical arguments + SHA-256; `CanonicalToolCall`/`ToolCallScope`;
     `ToolResult`/`ToolOutcome`/`ToolEvidence`/`ExecutionOutcome`/`EffectStatus`;
   - `registry/{schema,validate}.rs` — JSON-schema validator, canonicalize +
     validate arguments;
   - `execution/{budget,normalize_result}.rs` — `AttemptBudget`, bounded output,
     artifact refs, durable tags;
   - `lifecycle/{tool_state,transition}.rs` — `ToolOperationState`/`ToolAttemptState`
     (moved from `wind-domain::state`), `TransitionResult { previous, current, changed }`
     và transition graph (core-owned authority).
2. **`platform/wind-platform`** (member 29, target layout `platform/`):
   - `process/{spec,managed,env,sandbox}.rs` — process vocabulary, ownership
     manager, environment allowlist, sandbox policy data;
   - `os/windows/{launcher,sandbox}.rs` — Win32 launcher (Job Object, suspended
     start, pipes, quoting) và AppContainer mechanics;
   - `os/portable/launcher.rs` — `std::process` fallback (AppContainer fails
     closed);
   - `error::PlatformError` — capability-neutral error taxonomy.
3. **`wind-tool-runtime` trở thành adapter/bridge**:
   - `pipeline.rs` **xoá**, tách thành `pipeline/{mod,execution,ledger,reconcile,events}.rs`;
   - `process.rs` và `windows_sandbox.rs` **xoá** (re-export từ `wind-platform`);
   - `schema.rs` **xoá** (moved to core);
   - registry dùng core validation; `ToolOutcome` re-export từ core;
   - `ToolPipeline` giữ nguyên tên + constructor signature, `ToolError` giữ
     nguyên variants/mã lỗi qua mapping `PlatformError`/`ToolArgumentError`.
4. **Transition invariant** — mọi terminal event (`tool.operation.denied`,
   `tool.operation.finished`, `tool.operation.outcome_unknown`) chỉ được append
   khi `TransitionResult.changed == true`; stale transition trả invariant error
   thay vì publish event.
5. **Bridges** — `wind-contracts::{tool,dto}` và `wind-domain::state` re-export
   tường minh từ `wind-tooling`; caller cũ không đổi import.
6. **Debt allowlist co lại** — xoá `file_size_debt` (`pipeline.rs`, `process.rs`),
   `forbidden_import_debt` (`wind-tool-runtime` → `windows_sys::`) và
   `dependency_debt` (`wind-tool-runtime` → `rusqlite` dev; tamper test dùng
   SQL literal + `()` nên không cần SQLite dev-dep); stale-entry check PASS.
7. **Policies** — thêm `wind-tooling` + `wind-platform`; `wind-domain`/
   `wind-contracts` thêm `wind-tooling`; `wind-tool-runtime` nhận
   `wind-tooling`/`wind-platform` và bỏ `windows-sys`.
8. **Chưa làm (defer có lý do)** — physical tools vẫn ở
   `crates/wind-tool-runtime/src/tools/`; việc chuyển sang `adapters/tools/`
   thuộc P13 (giống `wind-providers` → `adapters/providers`), không tạo crate
   chỉ để đạt layout.

## P06 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 442 passed / 0 failed / 1 ignored |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites) |
| G4 | dependency architecture | PASS (`scripts/check-deps.ps1 -SelfTest`: 29 package, self-test fixture rejected; 11 arch tests PASS) |
| G5 | `pipeline.rs` deleted / `process.rs` split | PASS (`pipeline/{mod,execution,ledger,reconcile,events}.rs`; process mechanics tại `wind-platform`) |
| G6 | tool core không phụ thuộc `windows-sys` | PASS (`wind-tooling` chỉ `wind-kernel`; Win32 nằm trong `wind-platform`) |
| G7 | stale transition race PASS | PASS (`stale_tool_transition_does_not_publish_a_second_terminal_event`) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P06 chỉ move/extract (không đổi behavior) nên reference P00 vẫn áp dụng. Chạy khi có credential (đề xuất P07). |

P07 có thể bắt đầu.

## P07 deliverables (đã hoàn thành)

1. **`core/session/wind-session`** (member 30, target layout `core/session/`):
   - `domain/{mod,view}.rs` — `SessionMutation`/`SessionSummary`/`SessionView`/
     `TurnFixture` và single import surface cho vocabulary session
     (`SessionState`, `SessionMode`, `SessionCommand`, `SessionTransition`,
     `session_transition` vẫn khai báo ở `wind-domain`; P11 phân loại owner);
   - `lifecycle/{mod,create,command,fork,fixture,hold,query}.rs` — `SessionService`
     tách theo thao tác; `service.rs` (556 LOC) bị xoá hoàn toàn;
   - `history/{projection,snapshot}.rs` — `SessionProjection`, `SnapshotPayload`,
     `SNAPSHOT_VERSION`, `SnapshotService` (validate/checksum/rebuild);
   - `recovery/coordinator.rs` — `SessionRecovery` + `SessionRecoveryReport`
     (authoritative scan → snapshot validate → projection rebuild →
     `RECOVERY_HOLD`), logic session recovery rời `wind-app`;
   - `error.rs` — `SessionError` + `into_storage_error()` (map rollback marker
     cho `storage.commit`, thay `wind-app::recovery::session_to_storage`).
2. **`wind-app` chỉ còn composition**: `RecoveryCoordinator::run` giữ nguyên
   signature/summary; artifact scan ở `wind-app`, session recovery delegate
   sang `wind-session`; `runtime.rs`/`command_handler.rs`/`error.rs`/`lib.rs`
   chuyển import sang `wind-session` (bỏ `wind-session-runtime`).
3. **Compatibility bridge** — `crates/wind-session-runtime` chỉ còn
   re-export tường minh (không logic, không glob), giữ cả module path cũ
   `service`/`snapshot`/`history`/`error`.
4. **Debt allowlist co lại** — xoá `module_boundary_debt`
   (`crates/wind-session-runtime/src/service.rs`); stale-entry check PASS.
5. **Policies** — thêm `wind-session` (domain/contracts/storage/event-runtime);
   `wind-session-runtime` chỉ `wind-session`; `wind-app` thay
   `wind-session-runtime` bằng `wind-session`; CI job `ci-g02-runtime` thêm
   `-p wind-session`.
6. **Session tests** — `core/session/wind-session/tests/lifecycle.rs` (6 test:
   full lifecycle + event kinds, invalid transition không persist, fork không
   mutate source, complete bị chặn khi còn turn non-terminal, history unknown
   NOT_FOUND) và `tests/recovery.rs` (2 test: `RECOVERY_HOLD` idempotent không
   reset state, snapshot hợp lệ tăng tốc + corruption rebuild từ authority).
7. **AI navigation** — `core/session/wind-session/{README,ARCHITECTURE}.md`
   (routing table + authority/invariant); `docs/architecture/ai-navigation.md`
   cập nhật target + case 5 (primary capability = 1).
8. **Chưa làm (defer có lý do)** — `ports/` cho persistence inversion thuộc P10
   (chưa có dependency cần đảo, không tạo interface rỗng); semantic
   compaction/advanced memory ngoài scope P07.

## P07 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 450 passed / 0 failed / 1 ignored (442 P06 + 8 session test) |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites, không đổi behavior) |
| G4 | dependency architecture | PASS (`scripts/check-deps.ps1 -SelfTest`: 30 package, self-test fixture rejected; 11 arch tests PASS) |
| G5 | session recovery không còn ở `wind-app` | PASS (`wind-app/src/recovery.rs` chỉ compose artifact scan + `SessionRecovery`; logic ở `core/session/wind-session/src/recovery/`) |
| G6 | agent chỉ truy cập session qua `SessionReader` | PASS (`wind-agent` không import `wind-session`; adapter `wind-agent-runtime/src/adapters/sessions.rs` implement port) |
| G7 | session tests PASS | PASS (`cargo test -p wind-session`: 6 lifecycle + 2 recovery; `cargo test -p wind-app`: G02 durable runtime PASS) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P07 chỉ move/extract (không đổi behavior) nên reference P00 vẫn áp dụng. Chạy khi có credential (đề xuất P08). |

P08 có thể bắt đầu.

## P08 deliverables (đã hoàn thành)

1. **`core/context/wind-context`** (member 31, target layout `core/context/`):
   - `context_builder.rs` — `build_context`, `ContextBuildRequest`,
     `BuiltContext`, `ContextError`, `TruncationStrategy` + 5 unit test cũ;
   - `instruction/{scope,set}.rs` — `InstructionScope`, `InstructionSource`,
     `InstructionError`, `InstructionSet` (bất biến thứ tự precedence) + 3 unit
     test cũ;
   - `history/message.rs` — `HistoryMessage` render/token estimate;
   - `budget/token_budget.rs` — `estimate_tokens`, `ContextLimits` + 3 unit test
     mới cho budget math;
   - `lib.rs` — public API phẳng giữ nguyên như hai crate cũ (re-export tường
     minh qua module).
2. **Dependency cleanup** — crate gộp chỉ còn `wind-contracts` + `thiserror`
   (bỏ `wind-domain` không dùng của `wind-context-core`).
3. **Compatibility bridge** — `wind-context-core` và `wind-instruction-runtime`
   chỉ còn re-export tường minh (không logic, không glob).
4. **Rewire** — `wind-app` và adapter `wind-agent-runtime/src/adapters/context.rs`
   import `wind-context` trực tiếp; policy cập nhật
   (`wind-context` mới; hai bridge chỉ còn `wind-context`).
5. **Context tests** — `core/context/wind-context/tests/context_assembly.rs`
   (4 test): thứ tự instruction/history/input + system duy nhất; provenance
   `source_ref`; drop-oldest giữ newest; current input không bao giờ bị drop.
6. **Exit gate xác nhận** — agent chỉ dùng `ContextPort::build(...)`
   (`core/agent/wind-agent/src/ports/context_port.rs`), không biết instruction
   source/budget implementation; `wind-context` không import storage/agent.
7. **Chưa làm (defer có lý do)** — `ports/` (`memory_reader`,
   `instruction_source`) và `provenance/` là module first-class thuộc phase
   memory/retrieval; chưa có dependency thật nên không tạo interface rỗng.
8. **Docs** — `core/context/wind-context/{README,ARCHITECTURE}.md`;
   `docs/architecture/ai-navigation.md` cập nhật routing + case 7
   (primary capability = 1).

## P08 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 457 passed / 0 failed / 1 ignored (450 P07 + 11 unit + 4 integration − 8 unit test cũ đã chuyển) |
| G3 | 10/10 G04 invariants PASS | PASS (chat/E2E suites chạy qua context adapter, không đổi behavior) |
| G4 | dependency architecture | PASS (`scripts/check-deps.ps1 -SelfTest`: 31 package, self-test fixture rejected; 11 arch tests PASS) |
| G5 | `wind-context-core` compatibility-only | PASS (chỉ re-export `wind-context`; 0 logic) |
| G6 | `wind-instruction-runtime` compatibility-only | PASS (chỉ re-export `wind-context::instruction`; 0 logic) |
| G7 | Agent không còn tự assemble context details | PASS (`wind-agent` chỉ gửi `ContextRequest` qua `ContextPort`; builder/budget/instruction nằm trong `core/context`) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P08 chỉ move/extract (không đổi behavior) nên reference P00 vẫn áp dụng. Chạy khi có credential (đề xuất P09). |

P09 có thể bắt đầu.

## P09 deliverables (đã hoàn thành)

1. **`core/security/wind-security`** (member 32, target layout `core/security/`):
   - `policy/{engine,config,error}.rs` — từ `wind-policy` (precedence, hard
     constraints, TOML config); `policy/mod.rs` là import surface;
   - `approval/{runtime,error}.rs` — `ApprovalService` từ `wind-approval`
     (create/decide/expire/`vet_in_tx` một-lần trong transaction);
   - `sandbox/{profile,capability,preflight,error}.rs` — profile vocabulary,
     capability model + `from_host`, fail-closed preflight từ `wind-sandbox`;
   - `lib.rs` — public API cũ hợp nhất, vẫn re-export contract
     (`wind_contracts::policy::*`) tới P11.
2. **Win32 mechanics rời capability**:
   - handle-relative read/write/verify + atomic replace: `wind-workspace/src/handle.rs`
     → `platform/wind-platform/src/filesystem/{handle_relative,atomic,error}.rs`
     (`split_relative` giữ nguyên luật component);
   - sandbox capability probe: `wind-sandbox/src/capability.rs` →
     `platform/wind-platform/src/os/capabilities.rs`
     (`detect_sandbox_capabilities` trả facts thô; `SandboxCapabilities::from_host`
     giữ semantics `network/filesystem_isolation = appcontainer`);
   - Credential Manager: `wind-secrets/src/os_store.rs` (Win32) →
     `platform/wind-platform/src/os/windows/credentials.rs`; `wind-secrets` chỉ
     còn adapter naming/scheme/error-mapping, bỏ `windows-sys`.
3. **`wind-workspace` → `core/workspace/wind-workspace`** (crate name giữ
   nguyên nên caller `use wind_workspace::...` không đổi): `handle.rs` và
   `path::write_atomic` xoá (về platform); authority/protected paths/path
   resolver giữ nguyên. Pipeline gọi `wind_platform::filesystem::*` và map
   `FileOperationError` 1-1 về `ToolError::Path(PathError)` (ErrorCode không đổi).
4. **Compatibility bridges** — `wind-policy`/`wind-approval`/`wind-sandbox`
   chỉ còn re-export tường minh (kèm module path cũ `config`/`engine`/`error`,
   `service`, `capability`/`profile`). `detect()` không còn trên bridge:
   composition root inject probe từ `wind-platform`.
5. **Rewire** — `wind-tool-runtime` và `wind-app` import `wind-security`
   trực tiếp; `wind-app` nhận thêm `wind-platform` cho probe;
   `wind-app/tests/dependency_rules.rs` cập nhật allowlist.
6. **Tests chuyển và bổ sung** — `tests/policy.rs` (7), `tests/sandbox_preflight.rs`
   (7, thêm `capability_model_mirrors_appcontainer_isolation`),
   `tests/approval_flow.rs` (6), `platform/wind-platform/tests/handle_relative.rs`
   (4: component validation, round trip, atomic replace, junction TOCTOU race).
7. **Debt allowlist co lại** — xoá 3 `dependency_debt` (`wind-app` →
   approval/policy/sandbox), 3 `forbidden_import_debt` (workspace/secrets/sandbox
   → `windows_sys::`) và 2 `module_boundary_debt` (approval/sandbox
   `service.rs`); stale-entry check PASS. Policy mới `wind-security`
   (domain/contracts/storage); `wind-secrets` nhận `wind-platform`; bridge
   policies chỉ còn `wind-security`.
8. **Docs** — `core/security/wind-security/{README,ARCHITECTURE}.md`;
   `core/workspace/wind-workspace/{README,ARCHITECTURE}.md`;
   `platform/wind-platform/{README,ARCHITECTURE}.md` bổ sung filesystem/probe/
   credential; `docs/architecture/ai-navigation.md` cập nhật routing + case 6.
9. **Chưa làm (defer có lý do)** — `core/security/{risk,ports}` không tạo:
   risk hiện chỉ là `PolicyDecision.risky` (P11 phân loại owner); approval
   persistence inversion (ports) thuộc P10 khi có dependency thật cần đảo;
   P11 chịu trách nhiệm chuyển policy/approval contracts khỏi `wind-contracts`.

## P09 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 459 passed / 0 failed / 1 ignored (457 P08 + test chuyển/bổ sung) |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites; không đổi behavior) |
| G4 | dependency architecture | PASS (`scripts/check-deps.ps1 -SelfTest`: 32 package, 2 debt P12 còn lại, self-test fixture rejected; 11 arch tests PASS) |
| G5 | security core không `windows-sys` | PASS (cả 3 `forbidden_import_debt` Win32 của P09 đã xoá; probe/mechanics ở `wind-platform`) |
| G6 | protected violation = 0 | PASS (`protected_paths_are_denied_for_write` + pipeline `denied_path_never_reaches_the_executor`; handle TOCTOU race PASS trên `wind-platform`) |
| G7 | workspace core không filesystem-specific implementation | PASS (`handle.rs` + `path::write_atomic` xoá; `wind-workspace` không còn `windows-sys`; bytes do `wind_platform::filesystem` làm) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P09 chỉ move/extract/invert (không đổi behavior) nên reference P00 vẫn áp dụng. Chạy khi có credential (đề xuất P10). |

P10 có thể bắt đầu.

## P10 deliverables (đã hoàn thành)

1. **`platform/wind-platform/src/database`** (mechanics, di chuyển từ
   `wind-storage`):
   - `connection.rs` — `Durability`, `ConnectionSettings`, `PragmaReport`,
     `open_writer/open_reader`, `configure_writer/reader` (từ `bootstrap.rs`);
   - `integrity.rs` — `integrity_check`, `inspect_storage`, `StorageInspection`;
   - `transaction.rs` — `WriteTx` + single-writer queue `WriterHandle`;
   - `reader.rs` — `ReadConn` + `ReadPool`;
   - `migration.rs` — `Migration`/`MIGRATIONS` + forward-only runner;
   - `paths.rs`, `ownership.rs`, `error.rs`, `fault.rs`, `hash.rs`;
   - `store.rs` — `Storage` handle (`open/commit/read/shutdown`).
2. **`platform/wind-platform/src/messaging`**: `EventBus`, `EventSubscription`
   và `EventPointer` (từ `wind-event-runtime/src/bus.rs`); `wind-event-runtime`
   re-export để caller cũ không đổi import.
3. **`adapters/wind-adapters`** (member mới, `adapters/` layout đầu tiên):
   - `persistence/{identity,workspace,artifacts,backup,verification}.rs`;
   - `persistence/session/{repository,snapshot}.rs`;
   - `persistence/agent/{repository,task,turn}.rs`;
   - `persistence/events/{event,idempotency}.rs`;
   - `persistence/model/{request,usage,tool_call}.rs`;
   - `persistence/tooling/{operation,attempt,result,checkpoint,process}.rs`;
   - `persistence/security/approval.rs`; `persistence/rows.rs` (row decoding).
   `repository.rs` (2,500 LOC) và `tool_repository.rs` (1,411 LOC) bị xoá;
   file lớn nhất trong adapter là `model/request.rs` 415 LOC.
4. **`crates/wind-storage` thành compatibility bridge**: chỉ còn re-export
   tường minh `wind_adapters::persistence::*` + `wind_platform::database::*`
   (kèm module path cũ `bootstrap`, `backup`, `migration`). Toàn bộ caller cũ
   compile không đổi; P13 xoá crate.
5. **`wind-artifacts` hết `windows-sys`**: probe `owner_alive` chuyển thành
   `wind_platform::os::process_alive`; `forbidden_import_debt` của crate đã xoá.
6. **`wind-config/src/provider.rs` split**: 723 LOC → `provider/{mod,load,validate,tests}.rs`
   (max 305 LOC); `file_size_debt` đã xoá.
7. **Debt allowlist co lại** — xoá 3 `file_size_debt` (`repository.rs`,
   `tool_repository.rs`, `provider.rs`) + 1 `forbidden_import_debt`
   (`wind-artifacts` → `windows_sys::`); stale-entry check PASS. Policy mới
   `wind-adapters`; `wind-platform` nhận `rusqlite`; `wind-storage` chỉ còn
   `wind-adapters`/`wind-platform`; `wind-artifacts`/`wind-event-runtime` nhận
   `wind-platform`.
8. **Tests giữ nguyên hành vi**: 3 test `Storage` handle chuyển thành
   `crates/wind-storage/tests/storage_handle.rs`; 3 test bootstrap chuyển về
   `database/{connection,integrity}.rs`; toàn bộ suite migration/transaction/
   tool-ledger/policy chạy qua bridge mới.
9. **Chưa làm (defer có lý do)** — port inversion cho session/security/
   workspace (hiện vẫn dùng repository qua `wind-storage`) cần transaction
   boundary abstraction thuộc P12 composition root; physical adapters
   (`tools`, `providers`, `filesystem/artifacts`, `secrets`) chuyển vào
   `adapters/wind-adapters` ở P13 theo tiền lệ P06. Ghi tại
   `architecture-debt.md` §3.2 và `adapters/wind-adapters/ARCHITECTURE.md`.
10. **Docs** — `adapters/wind-adapters/{README,ARCHITECTURE}.md`;
    `platform/wind-platform/{README,ARCHITECTURE}.md` bổ sung database/
    messaging/process_alive; `docs/architecture/ai-navigation.md` cập nhật map.

## P10 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 459 passed / 0 failed / 1 ignored (không đổi so với P09) |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites) |
| G4 | dependency architecture | PASS (`check-deps.ps1 -SelfTest`: 33 package, 2 debt P12 còn lại, fixture rejected; 11 arch tests PASS) |
| G5 | `wind-storage` không còn god repository | PASS (`repository.rs`/`tool_repository.rs` xoá; adapter max 415 LOC) |
| G6 | atomicity tests PASS | PASS (`wind-storage` transactions + tool ledger + session/approval suites) |
| G7 | crash recovery PASS | PASS (`wind-cli --test crash_recovery`, artifact orphan suite) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P10 chỉ move/extract/invert (không đổi behavior) nên reference P00 vẫn áp dụng. Chạy khi có credential (đề xuất P11). |

P11 có thể bắt đầu.

## P11 deliverables (đã hoàn thành)

1. **`protocol/wind-protocol`** (member mới, target layout `protocol/`):
   - `command.rs`, `event.rs`, `receipt.rs`, `error.rs` — wire envelopes và
     `ContractError` chuyển từ `wind-contracts`; import id/error/time trực tiếp
     `wind-kernel`, version constants từ `wind-domain`;
   - `schema.rs` — generator command/event/errors/ids/protocol-version
     (`generate_all` 5 artifact); `schemas/model-protocol.schema.json` chuyển
     sang `core/model/wind-model/src/schema.rs`;
   - `tests/{contracts,schema_drift,dependency_rules}.rs` chuyển từ
     `wind-contracts` (contract tests + schema drift + allowlist).
2. **`crates/wind-fixtures`** (member mới, dev-support):
   - `clock`, `ids`, `provider`, `tool`, `worker`, `workspace` chuyển từ
     `crates/wind-contracts/src/fixtures/**`; `tests/fixtures.rs` (FIX-001..005
     + matrix) chuyển nguyên trạng sang crate mới;
   - `legacy.rs` — vocabulary/ports chỉ dùng bởi scripted doubles
     (`ModelRef`/`ModelRequest`/`ModelResult`/`ModelGateway`/`ToolExecutor`/
     `WorkerClient`); các trait gốc `ports::{ModelGateway, ToolExecutor,
     WorkerClient}` bị **DELETE** khỏi production (không có implementor/caller
     thật; `AppDependencies` bỏ 3 field không bao giờ được đọc).
3. **Policy + approval contracts về `wind-security`**: `policy/contract.rs`
   (`PolicyInput`/`PolicyDecision`/`PolicyOutcome`/`MatchedRule`/
   `PolicyRuleSummary`/`POLICY_VERSION`/`decision_binds`) và
   `approval/contract.rs` (`ApprovalRequest`/`ApprovalDecision`); engine/config/
   preflight/approval runtime import nội bộ; `wind-security` thêm phụ thuộc
   `wind-tooling` + `wind-protocol` (ContractError), bỏ `wind-contracts`.
4. **Tool execution contracts về `wind-tooling`**:
   `domain/tool_execution.rs` (`ToolExecutionReceipt`/`ToolExecutionContext`).
5. **Verification contracts về `wind-agent`**: `domain/verification.rs`
   (`VerificationCriterion`/`Request`/`CheckResult`/`Result`) — đặt trong
   `domain/` để `ports/verifier_port.rs` không import outer layer; runner/plan
   import `crate::domain::verification`.
6. **`wind-contracts` thành compatibility bridge** (P11 exit):
   - explicit re-export theo module path cũ (`command`/`dto`/`error`/`event`/
     `model`/`policy`/`ports`/`receipt`/`schema`/`tool`), không glob;
   - wrapper compat duy nhất: `tool::{canonical_arguments, arguments_hash}`
     (giữ `ContractError`) và `schema::generate_all` aggregation tạm thời;
   - `tests/dependency_rules.rs` phủ allowlist bridge + test `bridge_has_no_glob_reexports`;
     `tests/compat_bridge.rs` chứng minh root/module path cũ vẫn hoạt động;
   - `fixtures` feature + `wind-fixtures` dependency đã xoá khỏi bridge (mọi
     caller test chuyển sang `wind-fixtures`).
7. **Rewire caller theo owner** (không còn đi qua bridge):
   - `wind-agent` → `wind-kernel`/`wind-model`/`wind-tooling` (0 import contracts);
   - `wind-context`, `wind-session` (+proto/kernel), `wind-workspace`,
     `wind-security`, `wind-artifacts`, `wind-event-runtime`,
     `wind-command-runtime`, `wind-tool-runtime` (dto/model/tool/policy +
     `arguments_hash` owner), `wind-app` (protocol/kernel/model/tooling; bỏ
     contracts hoàn toàn);
   - tests dùng `wind-fixtures` trực tiếp.
8. **Debt/schema/CI**:
   - regenerated `schemas/*.json` (generator attribution wind-protocol/wind-model),
     `wind schema check` PASS;
   - POLICIES: thêm `wind-protocol`, `wind-fixtures`; cập nhật
     security/config/workspace/event/command/session/artifacts/secrets/context/
     model-gateway/agent/agent-runtime/tool-runtime/app;
   - `tests/architecture/metadata.valid.json` cập nhật graph mới;
   - CI `g04-contract` chuyển sang `-p wind-protocol` + `-p wind-contracts`;
     job fixture (CI-008) chuyển sang `-p wind-fixtures`.
9. **Docs** — `protocol/wind-protocol/{README,ARCHITECTURE}.md`;
   `crates/wind-fixtures/README.md`; README/ARCHITECTURE các capability cập nhật
   owner mới; `docs/architecture/ai-navigation.md` thêm routing protocol/
   fixtures + ghi chú bridge.
10. **Chưa làm (defer có lý do)** — xoá hẳn `wind-contracts` và các bridge còn
    lại thuộc P13; port inversion persistence của session/security/workspace
    thuộc P12/P13; policy `risk/` vẫn là `PolicyDecision.risky` (chuyển cùng
    owner security khi có consumer thật).

## P11 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 465 passed / 0 failed / 1 ignored (459 P10 + protocol/model/fixture tests di chuyển + compat bridge) |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites) |
| G4 | dependency architecture | PASS (`check-deps.ps1 -SelfTest`: 35 package mới có policy, self-test fixture rejected; 11 arch tests PASS) |
| G5 | AI sửa Agent không cần mở `wind-contracts` | PASS (`core/agent/wind-agent` không còn import `wind_contracts`; `cargo tree -p wind-agent` chỉ kernel/domain/model/tooling) |
| G6 | `wind-contracts` chỉ còn compatibility re-export | PASS (explicit re-export, 0 glob; `schema::generate_all` aggregation + 2 wrapper compat được ghi rõ) |
| G7 | schema drift + contract tests | PASS (`wind schema check`, `wind-protocol` 10 test, `wind-model` model contract 11 + schema drift 2) |
| G8 | G04 benchmark (major structural phase) | **NOT RUN trong session này** — cần credential live; P11 chỉ move/extract/invert (không đổi behavior), reference P00 vẫn áp dụng. Đề xuất chạy trước P12 khi có credential. |

P12 có thể bắt đầu.

## P12 deliverables (đã hoàn thành)

1. **`runtime/wind-runtime`** (member mới, target layout `runtime/`):
   - `bootstrap/{app,error,id_source,lifecycle}.rs` — config → observability →
     readiness, lifecycle states, `SystemIdSource`;
   - `composition/runtime_builder.rs` — `WindRuntime` + `RuntimeOptions` +
     startup order (config → storage → recovery → model/tooling → READY);
   - `composition/core_modules.rs` — `RuntimeCore` + `CommandDispatcher`
     (`pub(crate)`; build command, execute, post-commit publish);
   - `composition/repositories.rs` — storage paths/durability/ownership;
   - `composition/providers.rs` — catalog + provider adapters +
     `SecretStoreCredentialResolver` + gateway + agent runtime;
   - `composition/tooling.rs` — tool pipeline + approval + sandbox + coding loop;
   - `composition/adapters.rs` — `AgentWorkspace`, `SpillAdapter`,
     `DispatchAdapter`;
   - `composition/recovery.rs` — `RecoveryCoordinator`/`RecoverySummary`;
   - `composition/session_commands.rs` / `chat_commands.rs` — command handlers;
   - `composition/legacy.rs` — API pre-P12 (chuyển tiếp, P13 xoá);
   - `facade/{agents,sessions,models,tools,artifacts}.rs` — typed façade
     operations; `diagnostics/{doctor,schema}.rs`.
2. **Public surface facade-only** — `WindRuntime { agents, sessions, models,
   tools, artifacts }`; `Runtime` là alias chuyển tiếp. Không facade nào trả
   storage/repository/gateway/provider handle. `facade/agents` sở hữu
   `ChatOutcome`/`CodingTaskOutcome`/`CancelTurnOutcome`; `facade/tools` sở hữu
   `ToolLedgerSummary`.
3. **`wind-app` thành compatibility bridge** — `src/lib.rs` chỉ còn explicit
   re-export từ `wind-runtime`; `Cargo.toml` chỉ phụ thuộc `wind-runtime`;
   `tests/dependency_rules.rs` khoá bất biến bridge (không glob, không impl).
4. **CLI facade-only** — `apps/cli` chỉ phụ thuộc `wind-runtime` (+ clap/serde);
   mọi command dùng facade (`runtime.sessions.*`, `runtime.agents.*`,
   `runtime.models.*`, `runtime.tools.*`, `runtime.artifacts.*`);
   `wind-crash-helper` cũng đi qua facade. `apps/cli/tests/dependency_rules.rs`
   allowlist `wind-runtime` và cấm mọi import capability crate trong `src`.
5. **Test relocation** — 5 suite G02–G04 (`app_lifecycle`, `durable_runtime`,
   `g03_chat`, `g04_e2e`, `g04_stabilization`) chuyển từ `crates/wind-app/tests`
   sang `runtime/wind-runtime/tests`; không đổi behavior; G04 e2e tamper test
   bỏ `rusqlite::params!` để runtime không cần dev-dep `rusqlite`.
   `runtime/wind-runtime/tests/dependency_rules.rs` (mới) khoá allowlist deps +
   cấm import infra trong source composition root.
6. **Debt allowlist = 0 cho P12** — xoá 2 `dependency_debt`
   (`wind-app -> wind-tool-runtime`, `wind-app -> rusqlite`) và 1
   `file_size_debt` (`crates/wind-app/src/runtime.rs` 846 LOC, đã phân rã).
7. **Policies** — thêm `wind-runtime` (composition root: toàn bộ capability
   cores/adapters/platform, không external infra); `wind-app` chỉ
   `wind-runtime`; `wind-cli` chỉ `wind-runtime`.
8. **CI/scripts** — `ci-g02-runtime`, `g04-agent-e2e`, `g04-crash-recovery`
   chuyển `-p wind-app` → `-p wind-runtime`; `scripts/acceptance.ps1`,
   `scripts/g04-evidence.ps1`, `config/tools.toml` cập nhật.
9. **File-size** — mọi file production của `wind-runtime` < 700 LOC
   (max `diagnostics/doctor.rs` 489); `apps/cli` max 638 (review band).
10. **Docs** — `runtime/wind-runtime/{README,ARCHITECTURE}.md`;
    `crates/wind-app/README.md`; `docs/architecture/ai-navigation.md` cập nhật
    routing + capability map; `docs/operations/development-setup.md` sửa path
    `wind-runtime::schema`.
11. **Chưa làm (defer có lý do)** — `composition/legacy.rs` giữ API pre-P12 để
    5 suite cũ chạy nguyên trạng; P13 xoá legacy + bridge rồi migrate tests
    sang facade. `lifecycle/` không tách thành crate/module riêng vì chỉ có
    một enum nhỏ (`bootstrap/lifecycle.rs`). Log component string vẫn là
    `"wind-app"` (behavior freeze: `app_lifecycle` khớp chuỗi này); P13 có thể
    đổi sang `"wind-runtime"` như một thay đổi quan sát được có test cập nhật.

## P12 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 467 passed / 0 failed / 1 ignored (465 baseline + 2 guard test bridge/runtime) |
| G3 | 10/10 G04 invariants PASS | PASS (g04_stabilization + tool pipeline + CLI crash suites chạy qua `wind-runtime`) |
| G4 | dependency architecture | PASS (`check-deps.ps1 -SelfTest`: 36 package, self-test fixture rejected; 11 arch tests PASS) |
| G5 | apps/cli → `wind-runtime` only | PASS (`apps/cli/Cargo.toml` chỉ `wind-runtime` + clap/serde; dependency test quét `src` cấm import capability crate) |
| G6 | CLI không truy cập repository | PASS (`apps/cli/src` không còn `wind_storage::`/`.storage()`; dependency test cấm import capability crate). Test harness `crash_recovery` vẫn dùng legacy handle để assert DB-level all-or-nothing — P13 migrate cùng legacy module. |
| G7 | `wind-app` compatibility-only | PASS (`wind-app/src/lib.rs` chỉ explicit re-export; bridge guard test PASS) |
| G8 | G04 benchmark (major structural phase) | **SKIPPED — đã chạy ngoài session (theo xác nhận)**. P12 chỉ move/extract (không đổi behavior) nên reference P00 vẫn áp dụng. |

P13 có thể bắt đầu.

## P13 deliverables (đã hoàn thành)

1. **Giải thể `wind-domain`** — state vocabulary về owner:
   - `TurnState`/`TurnPhase`/`TaskState`/`AgentState`/`AgentStrategy`/
     `VerificationState` → `core/agent/wind-agent/src/domain/state.rs`;
   - `SessionState`/`SessionMode`/`SessionCommand`/`session_transition` →
     `core/session/wind-session/src/domain/state.rs`;
   - `ApprovalState` → `core/security/wind-security/src/approval/state.rs`;
   - `SchemaVersion`/`ProtocolVersion`/`ResourceVersion`/`IdempotencyKey` +
     `EventDraft` → `protocol/wind-protocol/{version,event}.rs`.
   `wind-agent` không còn phụ thuộc `wind-session`: `SessionReader` dùng
   `SessionRunState` (mirror enum), adapter map `SessionState → SessionRunState`.
2. **Port inversion cho session/security/workspace** (defer từ P10/P12):
   - `wind-session`: `ports::{SessionStore, SessionEventLog}` + rows
     (`domain/rows.rs`) về core; `wind-security`: `ports::ApprovalStore` +
     `ApprovalRequestRow`/`ApprovalDecisionRow`; `wind-workspace`:
     `ports::WorkspaceStore` + `PrincipalRow`/`WorkspaceRow`;
   - implementations `SqliteSessionStore`, `SqliteApprovalStore`,
     `SqliteWorkspaceStore` trong adapters; `EventStore` implement
     `SessionEventLog`. Core chỉ còn phụ thuộc `wind-platform` + protocol/kernel.
3. **Di chuyển crate logic về target layout**:
   - `wind-observability` → `platform/wind-platform/src/observability`
     (+ test `log_contract`); `wind-config` →
     `platform/wind-platform/src/configuration` (+ test `config_contract`);
   - `wind-providers` → `adapters/wind-adapters/src/providers`
     (+ test `gateway_pipeline`, `scripted_matrix`);
   - `wind-tool-runtime` → `adapters/wind-adapters/src/tools`
     (pipeline + concrete tools; + tests `tool_pipeline`, `windows_sandbox`);
   - `wind-artifacts` → `adapters/wind-adapters/src/filesystem` (+ test
     `artifacts`); `wind-secrets` → `adapters/wind-adapters/src/secrets`;
   - `wind-agent-runtime` adapters → `adapters/wind-adapters/src/agent`;
   - `wind-event-runtime` + `wind-command-runtime` →
     `adapters/wind-adapters/src/messaging`.
4. **Xoá bridge/legacy crates** — `wind-domain`, `wind-contracts`,
   `wind-storage`, `wind-app`, `wind-session-runtime`, `wind-context-core`,
   `wind-instruction-runtime`, `wind-policy`, `wind-approval`, `wind-sandbox`,
   `wind-model-catalog`, `wind-model-gateway`, `wind-providers`,
   `wind-artifacts`, `wind-secrets`, `wind-observability`, `wind-config`,
   `wind-event-runtime`, `wind-command-runtime`, `wind-tool-runtime`,
   `wind-agent-runtime`. Workspace còn **15 member**.
5. **Runtime composition root**:
   - xoá `composition/legacy.rs` + alias `Runtime`; public surface chỉ còn
     `WindRuntime { agents, sessions, models, tools, artifacts }`;
   - thêm protocol entry `WindRuntime::build_command`/`execute` và
     `models.gateway_metrics()`; 5 suite G02–G04 migrate sang facade;
   - DB-level asserts/tamper dùng `ReadPool` + adapters repos hoặc rusqlite
     (dev-dep); 2 test CAS (terminal turn resurrection, cancelled request
     cannot complete) chuyển sang `adapters/wind-adapters/tests/agent_cas.rs`.
6. **Debt = 0** — `architecture-debt.toml` không còn entry:
   file-size allowlist, dependency allowlist và legacy import allowlist đều
   rỗng. Chỉ còn exception chính thức (generated code, migration, fixture,
   static schema).
7. **Test mapping P12 → P13** (467 → 458 passed; +2 ignored hợp lệ):
   - xoá theo bridge: `wind-domain` `domain_contract` 8 +
     `infrastructure_independence` 2; `wind-contracts` `compat_bridge` 3 +
     `dependency_rules` 3; `wind-app` `dependency_rules` 2 (guard bridge):
     **−18**;
   - port sang owner: `wind-kernel` `domain_contract` 7 (error taxonomy + ID
     semantics) + `wind-protocol` `version.rs` 2 (schema/version contract):
     **+9**;
   - di chuyển nguyên trạng sang adapters/platform: gateway 18, tool pipeline
     15, windows sandbox 5, tool ledger 5, sqlite bootstrap 8, storage handle
     3, migrations 6, transactions 5, event sequence 6, approval flow 6,
     session lifecycle 6, recovery 2, artifacts 5, verification 6, config 15,
     log 7, provider/scenario 22 (gồm `scripted_matrix` 7 port lại khi rà
     soát), workspace registry 2, CAS 2;
   - net −9 = −18 bridge tests + 9 test port về owner (đúng bằng chênh lệch
     467 → 458).
8. **CI/scripts** — `.github/workflows/ci.yml`, `scripts/acceptance.ps1`,
   `scripts/g04-evidence.ps1` cập nhật sang crate mới; fixture
   `cli_deps_check_fixtures` và assertion được sửa theo layout 15 member.
9. **Docs** — `docs/refactor/{migration-ledger,architecture-debt}.md`,
   `docs/architecture/ai-navigation.md`, `docs/operations/development-setup.md`,
   README/ARCHITECTURE của `platform/wind-platform`, `adapters/wind-adapters`,
   `runtime/wind-runtime`, `crates/wind-fixtures`, `tests/architecture`, root
   `README.md` theo layout P13.
10. **Defer có lý do (đã chốt)**:
    - G04 benchmark live đã chạy ngoài session (theo xác nhận của chủ dự án) —
      không chạy lại vì P13 không đổi behavior;
    - log component string vẫn là `"wind-app"` (behavior freeze tới P15);
    - 2 test ignored hợp lệ: live provider smoke (cần `OPENROUTER_API_KEY`)
      và doctest `wind_kernel::macros::string_enum`.

## P13 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 458 passed / 0 failed / 2 ignored (live provider smoke + doctest, cả hai hợp lệ) |
| G3 | 10/10 G04 invariants PASS | PASS (`g04_stabilization` + `tool_pipeline` + CLI crash suites qua facade) |
| G4 | dependency architecture | PASS (`check-deps.ps1 -SelfTest`: 15 package, self-test fixture rejected; 11 arch tests PASS) |
| G5 | architecture debt = 0 | PASS (`architecture-debt.toml` không còn entry; chỉ exception chính thức) |
| G6 | apps/cli → `wind-runtime` only | PASS (`apps/cli/Cargo.toml` chỉ `wind-runtime` + clap/serde; dependency test quét `src`) |
| G7 | Không còn crate chỉ để `pub use` | PASS (21 bridge/legacy crate xoá; workspace 15 member, không crate nào chỉ re-export) |
| G8 | G04 benchmark (major structural phase) | **SKIPPED — đã chạy ngoài session (theo xác nhận)**; P13 chỉ di chuyển/xoá bridge (không đổi behavior), reference P00 vẫn áp dụng. |

P14 có thể bắt đầu.

## P14 deliverables (đã hoàn thành)

1. **Gate nghiệm thu** — `tests/architecture/ai_navigation.rs` (5 test), đăng ký
   là suite thứ 7 của `crates/wind-architecture-tests`, nên `cargo test
   --workspace` và CI job `ci-architecture` chạy tự động:
   - `capability_docs_expose_routing_table` — 12 capability có `README.md`
     (routing table `IF YOU NEED TO CHANGE`) + `ARCHITECTURE.md`;
   - `routing_targets_resolve` — mọi routing target trong 12 README + fixtures
     + `docs/architecture/ai-navigation.md` resolve thật (243 target);
   - `acceptance_cases_fit_navigation_budget` — 8 case của contract §4 (gồm P14
     test case 1–4) kiểm tra primary `<=1`, supporting `<=2`, top-level area
     `<=3`, primary file `<=6`, context `<=2000 LOC`, và capability suy ra từ
     navigation set phải nằm trong primary+supporting khai báo;
   - `acceptance_cases_route_from_capability_readme` — mỗi case route từ README
     capability tới đúng file (vd case 1: completion/ + termination/
     termination_policy.rs);
   - `agent_completion_case_never_needs_infrastructure` — case 1 không chứa
     `adapters/`, `platform/`, `runtime/`, `core/model/` trong navigation set và
     `wind-agent/Cargo.toml` không có `wind-adapters`/`wind-platform`/
     `wind-runtime`/`rusqlite`/`reqwest`.
2. **Kết quả đo** — `docs/architecture/ai-navigation.md` §4.1:
   - P14.1 `agent-no-terminate`: 1 capability, 1 area, 6 file, **382 LOC**;
   - P14.2 `reasoning-stream-timeout`: 1 capability, 5 file, **1273 LOC**;
   - P14.3 `cancelled-request-completed`: 1 capability, 5 file, **407 LOC**;
   - P14.4 `protected-file-violation`: 2 supporting (`core/workspace`,
     `adapters`), 2 top-level area, 6 file, **1613 LOC**;
   - 4 case còn lại của contract: duplicate tool calls (881), provider parser
     (850), session recovery (433, supporting `adapters`), wrong context (695).
   - Tất cả đạt budget; chỉ case 6 dùng tới 2 supporting capability / 2
     top-level area (trần 2/3).
3. **Sửa lỗi routing mơ hồ** — `core/session/wind-session/README.md` trỏ
   `src/persistence/session/store.rs` (đọc nhầm thành `wind-session/src/...`)
   nay là `adapters/wind-adapters/src/persistence/session/store.rs`.
4. **Docs** — `tests/architecture/README.md` bổ sung suite thứ 7 + cách chạy
   `--test ai_navigation -- --nocapture`; `docs/architecture/ai-navigation.md`
   đổi trạng thái P01 → nghiệm thu P14, thêm §4.1 và enforcement.
5. **Không đổi behavior** — P14 chỉ thêm test + tài liệu; không sửa code
   production, nên reference benchmark P00 vẫn áp dụng.

## P14 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 463 passed / 0 failed / 2 ignored (458 P13 + 5 test P14) |
| G3 | 10/10 G04 invariants PASS | PASS (không đổi runtime) |
| G4 | architecture suite | PASS (`cargo test -p wind-architecture-tests`: 16 test, gồm 5 test P14) |
| G5 | AI navigation acceptance | PASS (8/8 case đạt budget; 243 routing target resolve; case 1 chỉ 382 LOC và không cần adapter/SQLite/runtime) |
| G6 | protected-file violation = 0 | giữ nguyên (không đổi code runtime) |

P15 có thể bắt đầu.

## P15 deliverables (đã hoàn thành)

1. **P15.1 duplicate-call detection** — `core/agent/wind-agent/src/execution/duplicate_calls.rs`:
   `ToolCallFingerprint` (JSON key order + path separator chuẩn hoá), `RecentToolCallWindow`
   (bounded), `DuplicatePolicy`. Chỉ call read-only (`!effectful`) được suppress;
   mọi call effectful xoá window (context đổi). Tool result trả về model có
   `"duplicate": true` + `previous_call_id` + `previous_summary`.
2. **P15.2 loop detector** — `core/agent/wind-agent/src/termination/loop_detector.rs`:
   `StepSignature::ToolCalls(ToolCallFingerprint)`; phát hiện identical step lặp
   `loop_repeat_threshold` lần và chu trình `A -> B -> A -> B`. Lần phát hiện đầu
   append nudge message, lần thứ hai finalize `FAILED` với reason
   `loop detected (...)` — không bao giờ `COMPLETED`.
3. **P15.3 early completion** — `execution_loop.rs::try_complete` cache
   `VerificationResult` theo `effect_revision`: khi không có effectful call nào
   từ lần verify trước, verdict được tái sử dụng (pass → complete ngay, fail →
   repair round luôn) thay vì chạy lại deterministic verification.
4. **P15.4 tool economy** — `core/agent/wind-agent/src/execution/tool_economy.rs`:
   digest bounded (file read/written + last verification) chỉ append khi state
   đổi; `execution_loop.rs` chèn trước model step kế tiếp.
5. **P15.5 benchmark metrics** — `CodingReport.{duplicate_calls, loop_signals}`,
   CLI `wind task --json`, harness `bench.py` (`duplicate_calls_proposed`,
   `duplicate_calls_suppressed`, `loop_signals`), `scripts/kira_agent_benchmark.py
   inspect` thêm query `duplicate_tool_calls` + `turn_outcomes`.
6. **Policy** — `core/agent/wind-agent/src/domain/loop_policy.rs` (`LoopPolicy`)
   với `CodingLoop::with_loop_policy`; production dùng default.
7. **Tests** — 14 unit test (duplicate window, loop detector, tool economy) +
   `runtime/wind-runtime/tests/p15_optimization.rs` (5 acceptance test) + 4
   scripted scenario `p15-*` trong `scripted_scenarios.rs`.
8. **Docs** — `docs/refactor/optimization-p15.md`; README/ARCHITECTURE của
   `wind-agent` thêm routing/authority/invariant P15.

## P15 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace` | 482 passed / 0 failed / 2 ignored (463 P14 + 19 test P15) |
| G3 | 10/10 G04 invariants PASS | PASS (completion vẫn do deterministic verification quyết định; loop chỉ `FAILED`) |
| G4 | architecture suite | PASS (file-size, boundaries, dependency; không debt mới) |
| G5 | P15 acceptance | PASS (5/5 test: suppress + report, loop fail-fast, nudge recovery, alternating cycle, cached verification) |
| G6 | protected-file violation = 0 | giữ nguyên (không đổi authority/policy) |
| G7 | P15.5 benchmark wiring | PASS (offline harness dry-run `--run 0 --no-grade` trả đủ metric; live comparison chạy khi có `KIRA_API_KEY`) |

## P16 deliverables (đã hoàn thành)

1. **P16.1 evidence vocabulary** — `core/context/wind-context/src/evidence/{source,authority}.rs`:
   `EvidenceSource` (runtime verification > compiler/LSP > source/AST > static
   relation > architecture inference > LLM inference) và `Authority`
   (`L1 > L2 > L3`, suy ra từ source, không do caller chọn).
2. **P16.2 provenance bắt buộc** — `evidence/provenance.rs` + `evidence/evidence.rs`:
   `Provenance { workspace, path, content_hash, symbol, range, retrieval_reason }`,
   `Freshness` (fresh/stale/unknown); `Evidence::is_authoritative` chỉ đúng khi
   provenance đầy đủ và hash còn fresh. `EvidenceSet` resolve conflict theo
   strength (authority → source → confidence → id) và sắp thứ tự deterministic,
   không silently merge.
3. **P16.3 semantic history unit** — `history/unit.rs`: `ContextUnit`
   (`UserTurn`, `AssistantTurn`, `ToolExchange`, `RuntimeObservation`,
   `VerificationObservation`, `Summary`); `ToolExchange` chỉ tạo được qua
   `pair` (call + result, id khớp) nên compaction không thể tách đôi;
   `units_from_history` + `drop_oldest_units` bảo toàn atomicity.
4. **P16.4 working set contract** — `working_set.rs`: `WorkingSet` task/session
   scoped với `TaskScope` guard (`ForeignTask` error), file/symbol/observation/
   hypothesis/question state và `effect_revision`; `WorkingSetParts` cho adapter
   map/restore (P19 persistence dùng lại shape này).
5. **P16.5 ContextPort evolution** — `wind-agent/src/ports/context_port.rs`:
   request thêm `task`, `agent_state` (`ContextAgentState`), `working_set`,
   `evidence`; adapter `wind-adapters/src/agent/context.rs` map view → domain và
   validate authority/source + hash trước khi build. `BuiltContext` trả
   `authoritative_evidence`; agent và model không thấy raw L1/L2/L3.
6. **P16.6 ToolEconomy bridge** — `execution/tool_economy.rs` giữ nguyên digest
   rendering (P15 parity) và expose structured observations +
   `working_set(effect_revision)`; `execution_loop.rs` truyền `ContextStepState`
   qua `run_turn_step_with_context`. P19 mới cut-over hoàn toàn.
7. **Tests** — `core/context/wind-context/tests/evidence_foundation.rs` (7
   acceptance case) + unit test trong `evidence/`, `history/unit.rs`,
   `working_set.rs`, `agent_phase.rs` + `adapters/wind-adapters/tests/context_evidence.rs`.
8. **Docs** — README/ARCHITECTURE của `wind-context` (routing/authority/invariant
   P16), `wind-agent` README thêm route P16, `docs/architecture/ai-navigation.md`
   cập nhật khu vực context.

## P16 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 520 passed / 0 failed / 2 ignored |
| G3 | architecture suite | PASS (file-size, boundaries, public surface, dependency; không debt mới) |
| G4 | dependency checker (`wind deps check`) | PASS (15 package, không forbidden edge/cycle) |
| G5 | P15 acceptance unchanged | PASS (5/5: duplicate suppress, loop fail-fast, nudge recovery, alternating cycle, cached verification) |
| G6 | P16 acceptance (`evidence_foundation`) | PASS 7/7: atomic tool exchange, L3 không override L1, stale hash, unknown provenance, input không bị drop, working set task-scoped, deterministic ordering |
| G7 | protected-file violation = 0 | giữ nguyên (không đổi authority/policy) |

P17 (Code Intelligence L1/L2) có thể bắt đầu.

## P17 deliverables (đã hoàn thành)

1. **P17.1 capability** — `core/intelligence/wind-code-intelligence` (domain:
   `domain/`, `query/`, `ranking/`, `graph/`, `snapshot/`, `language/`);
   `core/intelligence/{README,ARCHITECTURE}.md`. Capability owner là Code
   Intelligence, không phải Context.
2. **P17.2 core không sở hữu mechanics** — implementation tại
   `adapters/wind-adapters/src/intelligence/{workspace,parser,index,persistence}`;
   index local `repo/.wind/intelligence/{index.db,metadata.json,schema-version}`;
   `.git/info/exclude` được thêm `.wind/` đúng một lần (marker chống trùng).
3. **P17.3 L1 records** — `FileRecord` (path/language/content_hash/size/
   modified_fingerprint/parse_status/origin), `SymbolRecord` (symbol_id/kind/
   name/qualified_name/path/byte_range/line_range/signature/parent/visibility),
   `ImportRecord`, `TestRecord`, `ConfigRecord`, `DocumentationRecord`,
   `PackageRecord`; Rust kinds: crate/module/struct/enum/trait/impl/fn/const/
   static/type alias/macro.
4. **P17.4 Tree-sitter Rust** — `tree-sitter` + `tree-sitter-rust` (deterministic,
   không LLM); pipeline scan → content hash → changed? → parse/retain →
   symbols/relations → atomic update. Invalidation bằng content hash, không
   dùng mtime/git SHA.
5. **P17.5 L2 relation graph** — edges `defines/contains/imports/implements/
   references/calls/tested_by/depends_on`; queries `definition/references/
   callers/callees/imports/dependents/tests_for/dependency_path/neighbors`;
   resolution thận trọng (chỉ tạo edge khi target duy nhất); không semantic
   embedding.
6. **P17.6 incremental** — hash bằng nhau → retain; khác → reparse + thay
   records theo path trong một transaction; file xoá → drop; corrupt/mismatch
   schema → deterministic rebuild.
7. **P17.7 README-first** — indexer nhận diện `README.md`, `ARCHITECTURE.md`,
   `Cargo.toml`, module layout (`mod` declarations), routing tables; docs facts
   mang `FactOrigin::Documentation` thấp hơn `Source` (rank 1 < 3).
8. **Tests** — core unit (domain/snapshot/graph/ranking/language) +
   `code_index_rust.rs` (precision corpus, definition 100%, relations, docs
   authority) + `code_index_incremental.rs` (7 case P17.6) + nhánh
   `code-intelligence-index` trong `ai_navigation.rs`.

## P17 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | PASS (toàn workspace) |
| G3 | index full build deterministic | PASS (`full_build_is_deterministic_across_discovery_order`) |
| G4 | incremental update deterministic | PASS (`one_edit_reparses_exactly_one_file...`, `touch...zero reparse`) |
| G5 | Rust symbol precision ≥ 98% | PASS (corpus khớp 11/11 symbol, precision 100%) |
| G6 | Rust definition lookup 100% acceptance corpus | PASS (`definition_lookup_is_exact_on_the_acceptance_corpus`) |
| G7 | stale symbol rate 0 | PASS (`symbol_rename_leaves_no_stale_symbol`) |
| G8 | hash invalidation tests | PASS (touch/one-edit/dirty source) |
| G9 | restart reuse + corrupt rebuild | PASS (`restart_reuses_the_persisted_index`, `corrupt_index_rebuilds_deterministically`) |
| G10 | dependency checker (`wind deps check`) | PASS (16 packages, không forbidden edge/cycle) |
| G11 | P14 routing 8/8 unchanged | PASS (5 test ai_navigation, 8 case cũ + case P17 mới) |

P18 (L3 Architecture + Context Planner) có thể bắt đầu.

## P18 deliverables (đã hoàn thành)

1. **P18.1 task analyzer** — `wind-context/src/planner/{task,intent,scope}.rs`:
   intent (UNDERSTAND/FIX/ADD/REFACTOR/VERIFY, lexicon Anh-Việt), scope S0..S4
   (`ScopeLevel`) tính từ reach của targets, `TaskRequest`/`TaskAnalysis` với
   `primary_capability()` + `unresolved_tokens` (token lạ không được đoán vào plan).
2. **P18.2 risk model** — `planner/risk.rs`: `RiskProfile` 7 chiều cố định
   (blast_radius, state_mutation, persistence, external_interface, concurrency,
   security, migration), `RiskLevel` + `severity()`/`raised()`,
   `requires_l1_verification()`. README typo → low; CAS + persistence +
   state mutation → high.
3. **P18.3 need scoring** — `planner/plan.rs`: `RetrievalPlan { primary,
   supporting, verification, targets, depth, budget }`; phase mix P18.7
   (UNDERSTAND/PLAN → L3+L2, IMPLEMENT → L2+L1, VERIFY → L1+L2, Repair expand
   L1+L2, failure expand L2, architectural surprise refresh L3).
4. **P18.4 L3 deterministic architecture** — `planner/architecture.rs`:
   entity `Capability/Subsystem/Responsibility/Boundary/Flow/EntryPoint/
   Invariant` derive từ package/module boundaries, docs routing rows, symbols,
   Cargo dependencies, cross-capability imports + calls (L2). Routing deterministic
   bằng token scoring (package 8 > responsibility 4 > symbol 2 > path 1) × idf.
5. **P18.5 hybrid LLM interpretation** — `planner/inference.rs`:
   `ArchitectureInference` chỉ được accept khi cite evidence runtime giữ,
   provenance đầy đủ và hash còn fresh; thiếu evidence → reject.
6. **P18.6 conflict resolver** — `reconcile_claim`: L1/L2 thắng L3
   (`ClaimStatus::Conflicted`), hash đổi → `Stale`; không silent merge.
7. **Adapter mapping** — `adapters/wind-adapters/src/intelligence/architecture.rs`:
   `workspace_member_roots` (parse `[workspace].members`, glob 1 cấp) +
   `architecture_facts(index, workspace, members)`; target routing resolve
   theo crate root, bỏ target không resolve (không đoán).
8. **Docs facts mở rộng (schema v2)** — `RoutingRowRecord` (label + targets)
   và `invariants` trong `DocumentationRecord`; markdown parser trích bảng
   routing + list item dưới heading `Invariants`; `INDEX_SCHEMA_VERSION = 2`
   (mismatch → rebuild deterministic).
9. **Tests** — `core/context/wind-context/tests/context_planner.rs` (8 case:
   determinism, targets/intent/scope/risk, high-risk L1 verification,
   docs-only low risk, L1/L2 vs L3, LLM gate, phase mix) +
   `adapters/wind-adapters/tests/planner_routing.rs` (P14 8 prompt → primary
   capability 8/8 trên index thật, determinism + flows/entry points/invariants).
10. **Docs** — `wind-context/{README,ARCHITECTURE}.md`; `core/intelligence/
    {README,ARCHITECTURE}.md`; `docs/architecture/ai-navigation.md` (route P18).

## P18 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 599 passed / 0 failed / 2 ignored |
| G3 | architecture suite | PASS (file-size, boundaries, public surface, dependency; không debt mới; routing target mới resolve) |
| G4 | dependency checker (`check-deps.ps1 -SelfTest`) | PASS (16 packages, không forbidden edge/cycle) |
| G5 | 8 P14 cases: primary capability correct | PASS 8/8 (`planner_routing`) |
| G6 | architecture conflicts: L1/L2 wins | PASS (`l1_and_l2_facts_beat_conflicting_l3_claims`, `reconcile_claim`) |
| G7 | high-risk mutation: L1 verification required | PASS (`high_risk_mutation_requires_targeted_l1_verification`) |
| G8 | planner deterministic input: same facts → same plan | PASS (`same_facts_produce_the_same_analysis_and_plan`, routing determinism) |
| G9 | LLM L3 without evidence: rejected | PASS (`llm_l3_without_evidence_is_rejected`, `validate_inference`) |
| G10 | P15/P16/P17 acceptance unchanged | PASS (P15 5/5, P16 7/7, `code_index_rust` 5/5, `code_index_incremental` 7/7) |
| G11 | protected-file violation = 0 | giữ nguyên (không đổi authority/policy) |

P19 (Context Pack + Durable Working Set) có thể bắt đầu.

## P19 deliverables (đã hoàn thành)

1. **P19.1 Context Pack** — `core/context/wind-context/src/pack/{mod,render}.rs`:
   `ContextPack` với 12 section cố định (Task, Relevant architecture, Flow,
   Primary implementation, Symbols, Dependencies, Changed state, Failed
   verification, Invariants, Open questions, Hypotheses, Evidence), render
   deterministic vào đúng một system message sau instructions. Không gửi dump
   L1/L2/L3; chỉ evidence authoritative (fresh hash + provenance đầy đủ +
   conflict winner) mới vào pack.
2. **P19.2 Minimum Sufficient Context** — `pack/{budget,candidate}.rs`:
   budget chia cố định (instructions 10, task 3, architecture 10, relations 10,
   source 30, working set 7, history 10, safety reserve 20); mỗi section tiêu
   ngân sách riêng nên history không thể ăn source. Scoring deterministic:
   authority, task relevance, target relevance, freshness, risk, novelty,
   token cost; mandatory line (changed state, failing verification, open
   questions, hypotheses) luôn sống sót. Locality cap P14: primary ≤ 6 file,
   symbols ≤ 12 khi chưa có plan (plan budget override).
3. **P19.3 Durable Working Set** — `working_set/snapshot.rs` +
   `adapters/wind-adapters/src/agent/working_set.rs` + migration
   `0005_working_set.sql`: snapshot versioned (files, hashes, symbols, failing
   verification, questions, hypotheses, effect revision), keyed theo turn;
   restore + `revalidate` so hash với workspace và loại entry đã đổi/biến mất;
   hypothesis luôn `hypothesis=true confidence evidence[...]`. Port
   `wind_agent::ports::working_set_store::WorkingSetStore`; loop load khi resume,
   save sau mỗi tool batch và mỗi verification.
4. **P19.4 Absorb ToolEconomy** — `execution/working_set_tracker.rs` (thay
   `tool_economy.rs`): bỏ `take_digest()` và prompt injection; tool result
   `content_hash`/`after_hash` được capture vào file state; `LoopPolicy.tool_economy`
   → `working_set`. Tool state chỉ tới model qua Context Pack adapter dựng.
5. **P19.5 Deterministic compaction** — `pack/compact.rs`:
   dedupe evidence theo subject/identity, collapse tool exchange trùng (giữ
   nguyên cặp call+result), compact runtime observation/summary trùng, drop
   turn rỗng; không có LLM summary trong path. `build_context` chuyển history
   sang `ContextUnit`, compact rồi mới truncate (fallback per-message khi
   history lệch cặp).
6. **Tests** — `core/context/wind-context/tests/context_pack.rs` (11 case gate),
   unit test `pack/*`, `working_set/snapshot.rs`;
   `adapters/wind-adapters/tests/working_set_store.rs` (4 case SQLite round trip +
   revalidation + corrupt payload + schema tương lai);
   `adapters/wind-adapters/tests/context_evidence.rs` (pack tới system message);
   `runtime/wind-runtime/tests/p19_context_pack.rs` (4 case restart reload + stale
   invalidation + row per-turn); `p15_optimization.rs` cập nhật assertion
   (digest biến mất, working set row là nguồn sự thật).
7. **Docs** — `wind-context/{README,ARCHITECTURE}.md` (routing P19 + invariant
   17–20); `wind-agent/README.md`; `docs/architecture/ai-navigation.md`;
   `migrations/sqlite/0005_working_set.sql`.

## P19 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 633 passed / 0 failed / 2 ignored (P18: 599 → +34 test P19) |
| G3 | architecture suite | PASS (file-size, boundaries, public surface, dependency; routing target mới resolve) |
| G4 | dependency checker (`check-deps.ps1 -SelfTest`) | PASS (16 packages, không forbidden edge/cycle) |
| G5 | wrong-context acceptance 100% | PASS (`wrong_context_never_enters_the_pack`, `stale_evidence_can_never_be_packed_after_revalidation`) |
| G6 | tool call/result pairing 100% | PASS (`tool_call_result_pairing_survives_compaction`) |
| G7 | stale evidence in ContextPack = 0 | PASS (authoritative filter + revalidation test) |
| G8 | P14 navigation: primary files ≤ 6 target | PASS (`locality_target_holds_without_a_plan`, plan budget override) |
| G9 | duplicate context evidence < 5% | PASS (`duplicate_context_evidence_stays_below_five_percent`, đo 0%) |
| G10 | durable working set: restart resume + revalidation | PASS (`working_set_store` 4/4, `p19_context_pack` 4/4) |
| G11 | P15 acceptance unchanged | PASS (5/5 sau cut-over; digest bị thay bằng working set row) |
| G12 | protected-file violation = 0 | giữ nguyên (không đổi authority/policy) |

P20 (Coding Tools + Verification Intelligence) có thể bắt đầu.

## P20 deliverables (đã hoàn thành)

1. **P20.1 intelligence tools** — `adapters/wind-adapters/src/tools/concrete/`:
   `query.rs` (`repository_tree`, `grep_text`), `symbols.rs` (`find_symbol`,
   `find_definition`, `find_references`, `callers`, `callees`,
   `dependency_path`, `find_tests`, `read_symbol`). Tool không tự parse repo:
   query qua `CodeIntelligencePort` (`ctx.intelligence_index()`);
   `grep_text` chỉ đọc byte. Sau mỗi mutation pipeline tự refresh index
   incremental (`ToolPipeline::with_intelligence`).
2. **P20.2 batch reads** — `concrete/batch.rs` `read_files`: đọc nhiều file/
   symbol trong một round, parallel bằng `std::thread::scope` (read-only),
   kết quả deterministic theo request index. Batch mutation bị cấm: schema
   chỉ nhận `path/symbol/start_line/max_bytes`, tool là `ReadOnly`.
3. **P20.3 tool result provenance** — mỗi read result mang `path`, line/byte
   range, `content_hash`, `symbol`, `truncated`, `artifact_id`; working-set
   tracker ghi từng entry của `read_files`.
4. **P20.4 verification intelligence** — `concrete/verify.rs` (`diagnostics`,
   `format_changed`, `compile_target`, `lint_changed`) +
   `concrete/verify_targeted.rs` (`run_targeted_tests`, `verify_diff`, có
   `suggested_tests` từ graph). Planner
   `adapters/wind-adapters/src/agent/verification_targets.rs` map changed
   symbol → `tested_by` edges → test command; fallback path/name heuristic →
   language checker (`cargo check -p`, `python -m py_compile`). Port
   `wind_agent::VerificationTargetPort`.
5. **P20.5 automatic verification policy** — `VerificationMode {Auto, Ask,
   Manual}` (default `Auto`) trong `wind-agent`; `verification/targeted.rs`
   resolve plan (explicit thắng, derived dedupe deterministic); loop derive
   khi effects observed và chỉ COMPLETE sau verification pass. Commands cố
   định, không nhận executable/args từ model; `config/tools.toml`
   `verification_mode`.
6. **P20.6 Python language pack** — `intelligence/parser/python.rs`
   (tree-sitter-python): class → `Struct`, method → `Function`, module const →
   `Const`, imports tuyệt đối/tương đối resolve qua `__init__.py`, pytest
   `test_*`/`tests/` → `TestRecord` + `tested_by`. L1/L2 schema không đổi.
7. **P20.7 mutation tools** — giữ `write_file`/`edit_file`/`apply_patch`;
   thêm `preview_patch` (ReadOnly) dùng chung `prepare_edits`, trả resulting
   hashes nhưng không ghi.
8. **Tests** — `code_index_python` (5), `p20_symbol_tools` (8, gate
   definition accuracy 100% ≥ 98%, references precision 100% ≥ 95%, batch
   order, preview/apply parity), `p20_verification_targets` (4, targeted test
   recall 100% ≥ 90%), `runtime/wind-runtime/tests/p20_verification_auto.rs`
   (4: Auto verify sau mutation không cần plan, Manual fail, empty derivation
   fail, explicit plan thắng), wind-agent unit tests `verification::targeted`.
9. **Docs** — `core/intelligence/{README,ARCHITECTURE}.md`;
   `adapters/wind-adapters/README.md`; `docs/architecture/ai-navigation.md`.

## P20 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 671 passed / 0 failed / 2 ignored (P19: 633 → +38 test P20) |
| G3 | architecture suite | PASS (file-size, boundaries, public surface, dependency, ai_navigation) |
| G4 | dependency checker (`check-deps.ps1 -SelfTest`) | PASS |
| G5 | find definition accuracy ≥ 98% | PASS (`find_definition_accuracy_is_at_least_98_percent`, 100%) |
| G6 | references precision ≥ 95% | PASS (`references_precision_is_at_least_95_percent`, 100%) |
| G7 | batch read order deterministic | PASS (`batch_reads_keep_request_order_deterministically`) |
| G8 | batch mutation prohibited | PASS (`batch_reads_are_read_only_and_mutation_batches_are_rejected`, `verification_tools_are_fixed_commands_not_a_shell`) |
| G9 | targeted test recall ≥ 90% | PASS (`targeted_test_recall_meets_the_acceptance_gate`, 100%) |
| G10 | verification after mutation 100% | PASS (`auto_mode_verifies_a_mutation_without_an_explicit_plan`; P15 acceptance unchanged) |
| G11 | stale write protection unchanged | PASS (P15/P19 acceptance full pass) |
| G12 | protected-file violations = 0 | giữ nguyên (không đổi authority/policy) |

P21 (Closed-loop Coding Intelligence) có thể bắt đầu.

## P21 deliverables (đã hoàn thành)

1. **P21.1 context rebuild** — full deterministic rebuild vẫn là truth. Adapter
   planner `adapters/wind-adapters/src/agent/planner.rs` derive L3 model +
   `analyze_task` + `build_plan` + L1/L2 evidence resolver, cache theo
   `(index generation, task)`; `WorkspaceIntelligence::generation()` bump mỗi
   refresh nên một index rebuild không bao giờ phục vụ planning cũ.
   `ContextCorePort` đưa `scope/intent/risk/plan/architecture/evidence` vào
   `build_pack`; loop truyền phase động (`ContextStepState.phase`):
   `UNDERSTAND → IMPLEMENT → VERIFY → REPAIR` (`execution_loop.rs::next_phase`).
   ContextDelta vẫn chỉ là optimization (deferred), rebuild toàn phần cho cùng
   semantic output (test `a_cache_loss_rebuilds_the_same_context`).
2. **P21.2 anti-hallucination gates** — port mới
   `wind_agent::ports::mutation_gate` (`MutationGatePort`,
   `MutationVerdict::{Allow,Block}`, `GateRequirement`). Trước mỗi workspace
   mutation, `tool_step.rs` hỏi gate: target identified, current hash/freshness
   known, L1 evidence, risk classification; high-risk/cross-system thêm L2
   impact analysis (verdict `Allow` mang impact lines, gắn vào tool result).
   Block trả `MUTATION_GATE_BLOCKED` (structured, counts budget, không đổi
   state). `IntelligencePlanner` implement gate trên index thật; `config/tools.toml`
   `mutation_gate = "auto" | "off"`, `RuntimeOptions.mutation_gate` override cho
   test.
3. **P21.3 internal acceptance suite** —
   `adapters/wind-adapters/tests/p21_acceptance.rs`: 24 task / 6 category
   (local bug, multi-file bug, new feature, refactor, architecture/cross-capability,
   regression/debug), phủ đủ 12 situation bắt buộc; mỗi task phải route đúng
   primary capability, có target + authoritative evidence, plan deterministic.
   Case wrong architecture doc kiểm tra L1 thắng L3 (`reconcile_claim`).
4. **P21.4 metrics** — `CodingReport` thêm `repairs`, `mutations`,
   `blocked_mutations`, `stale_evidence_blocks`, `verification_runs`,
   `verification_cache_hits`, `context_tokens`; CLI `wind task` in JSON/text.
   Hai hard gate: unsupported architectural claims = 0 (pack chỉ nhận
   authoritative evidence), mutation based on stale L1 evidence = 0 (gate chặn
   trước dispatch; `stale_evidence_blocks` đo riêng).
5. **P21.5 external benchmark** — spec campaign
   `docs/development/phase-21/p21-external-campaign.md` + validator
   `tests/acceptance/p21_campaign_spec_test.ps1` (PASS): 2 arm P15 baseline vs
   P21, Terminal-Bench 2.x 10–20 task + SWE-bench 10–20 task, 17 metrics, 3 hard
   gate. Trạng thái **NOT_RUN** (cần chạy external, không thực hiện trong repo).
6. **Tests** — `p21_mutation_gate` (7), `p21_closed_loop` adapter (5),
   `p21_acceptance` (5), `runtime/wind-runtime/tests/p21_closed_loop.rs` (2),
   `wind-agent` unit test `next_phase_follows_the_run_state`, scenario
   `p21-gate-blind-write` (blind mutation bị chặn → read → retry → COMPLETE).
7. **Docs** — `core/agent/wind-agent/README.md`,
   `core/context/wind-context/{README,ARCHITECTURE}.md`,
   `adapters/wind-adapters/README.md`, `config/tools.toml`.

## P21 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --all -- --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 691 passed / 0 failed / 2 ignored (P20: 671 → +20 test P21) |
| G3 | architecture suite | PASS (file-size, boundaries, public surface, dependency, ai_navigation) |
| G4 | dependency checker (`check-deps.ps1 -SelfTest`) | PASS (16 packages, không forbidden edge/cycle) |
| G5 | internal acceptance 24 task / 6 category | PASS (`p21_acceptance`, đủ 12 situation, routing + evidence + deterministic) |
| G6 | mutation target identified + fresh hash + L1 + risk | PASS (`p21_mutation_gate` 7/7) |
| G7 | high-risk mutation có L2 impact analysis | PASS (`high_risk_mutations_report_the_l2_impact`) |
| G8 | mutation based on stale L1 evidence dispatched = 0 | PASS (`stale_l1_evidence_never_dispatches_a_mutation`; runtime `stale_evidence_blocks = 0`) |
| G9 | unsupported architectural claims = 0 | PASS (pack chỉ nhận authoritative evidence; wrong-doc case → `Conflicted`) |
| G10 | context rebuild deterministic (cache loss) | PASS (`a_cache_loss_rebuilds_the_same_context`) |
| G11 | P15/P19/P20 acceptance unchanged | PASS (`p15_optimization` 5/5, `p19_context_pack` 4/4, `p20_verification_auto` 4/4) |
| G12 | protected-file violations = 0 | giữ nguyên (không đổi authority/policy) |
| G13 | P21.5 external campaign spec valid | PASS (validator; run status NOT_RUN) |

P16–P21 hoàn tất. Bước cuối còn lại là **chạy external campaign** (P21.5) theo
spec; không có thay đổi kiến trúc nào thêm.



---

## WA02 — Gom mã theo capability và ownership (2026-09-18)

Baseline vào: `f945c39` (WA01 đã đóng). Kiểu thay đổi: **move-only** (giữ tên
package, không đổi behavior). Rollback: revert commit (Cargo paths + docs).

| Bước | Mục tiêu | Trạng thái | Bằng chứng |
|---|---|---|---|
| P1 | Khóa owner/boundary, batch ledger, CAPABILITY.toml schema, shim registry | DONE | `docs/architecture/shim-registry.md`; `CAPABILITY.toml` (11 owner) |
| P2/B1 | `kernel/wind-kernel`; `services/router/{wind-model,wind-router}`; platform modules giữ trong `wind-platform` | DONE | `Cargo.toml`; `cargo check`; `wind deps check` PASS (17 package) |
| P3/B2 | `capabilities/workspace/wind-workspace`, `capabilities/security/wind-security` | DONE | move-only + arch tests PASS |
| P3/B3 | `capabilities/intelligence/{wind-code-intelligence,context/wind-context}`, `capabilities/execution/wind-tooling` | DONE | routing/planner tests updated và PASS |
| P3/B4 | `capabilities/agent/{wind-agent,session/wind-session}` | DONE | `turn_state_machine`/`completion` PASS |
| P4 | root `ARCHITECTURE.md`, `CAPABILITY.toml`, `scripts/generate-capability-catalog.py`, `docs/architecture/capability-catalog.json` | DONE | catalog deterministic (sha256 lặp lại); `--check` PASS |
| P5 | `tests/README.md`, shim registry, progress | DONE (P5.T2 ADR move defer) | docs cập nhật; ADR `docs/adr` → `docs/decisions` để PR tài liệu riêng |

### Gate

- `cargo clippy --workspace --all-targets --all-features -- -D warnings`: PASS.
- `cargo fmt --all -- --check`: PASS.
- `cargo test --workspace --locked --all-features --no-fail-fast`: 1039 passed, 3 ignored, **1 failed**.
  - `runtime/wind-runtime/tests/g04_e2e.rs::e2e_06_cancel_terminates_a_running_process` — **pre-existing**, tái lập y hệt trên worktree baseline `f945c39` (AppContainer exec `powershell Start-Sleep` fail nhanh trong môi trường này). Không phải regression WA02.
- `wind deps check -SelfTest`: PASS; 17 package, 0 forbidden edge/cycle.
- Catalog drift `--check`: PASS.

### Routing L3

Capability regroup theo target: `agent` (agent+session) và `intelligence`
(index+context) là một capability, nhưng crate được đặt ở thư mục con
(`capabilities/agent/session/`, `capabilities/intelligence/context/`) nên
`capability_area` trả về area tách biệt (`capabilities/agent/session`,
`capabilities/intelligence/context`). Điều này giữ nguyên routing/planner
baseline (P18/P21 `planner_routing` 8/8, `p21_acceptance` 24/24, P14 5/5).

### Exception còn lại

`adapters/wind-adapters` (legacy, `split_deadline = "WA03"`); move ADR sang
`docs/decisions/` (WA02.P5.T2) để PR tài liệu riêng vì đổi cả description
schema sinh (`schemas/model-protocol.schema.json`).

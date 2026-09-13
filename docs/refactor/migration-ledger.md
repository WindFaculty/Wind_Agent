# Migration Ledger (P00 → P15)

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
| P03 | Decompose agent runtime in-place | `wind-agent-runtime` → capability layout, xoá `service.rs` | PENDING | 390+ regression, 10/10 invariant, no file >700 LOC | — |
| P04 | Create `core/wind-agent` | ports + `TurnStateMachine::transition`, compat bridge | PENDING | agent không import storage/provider concrete | — |
| P05 | Build `core/wind-model` | gateway + catalog + model domain, `ProviderPort` | PENDING | không import `wind-providers`; stream invariant PASS | — |
| P06 | Refactor Tooling | tool semantics vs execution; `pipeline.rs` xoá, `process.rs` tách | PENDING | tool core không `windows-sys`; stale transition race PASS | — |
| P07 | Session Core | session lifecycle + recovery về `core/session` | PENDING | recovery rời `wind-app`; session tests PASS | — |
| P08 | Context Core | `wind-context-core` + `wind-instruction-runtime` → `core/context` | PENDING | compat-only; Agent dùng `ContextPort` | — |
| P09 | Security + Workspace | policy/approval/sandbox → `core/security`; workspace authority | PENDING | protected violation = 0; core không windows-sys | — |
| P10 | Split persistence & platform | DB mechanics → `platform/database`; persistence adapters | PENDING | atomicity + crash recovery + G04 state invariant PASS | — |
| P11 | Dissolve `wind-contracts` | phân loại symbol về capability owner | PENDING | AI sửa Agent không cần mở `wind-contracts` | — |
| P12 | Build `wind-runtime` composition root | thu nhỏ `wind-app`, facade-only public API | PENDING | CLI chỉ dùng `wind-runtime`; không truy cập repository | — |
| P13 | Remove compatibility crates | xoá legacy re-export crate | PENDING | architecture debt = 0; full gate | — |
| P14 | AI navigation acceptance | đo locality theo case | PENDING | primary capability ≤1, files ≤6 | — |
| P15 | Agent loop & latency optimization | duplicate detection, loop detector, early completion | PENDING | benchmark; correctness không đổi | — |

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

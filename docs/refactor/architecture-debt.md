# Architecture Debt (baseline P00 → P13)

Danh sách nợ kiến trúc đã biết tại baseline. Từ P01 trở đi:
**existing debt = allowed tạm thời trong allowlist; new debt = forbidden.**

> **P13 DONE — architecture debt = 0.** `architecture-debt.toml` không còn entry
> nào (file-size, dependency, legacy import đều rỗng); chỉ còn exception chính
> thức: generated code, migration, fixture, static schema. Tài liệu này giữ lại
> lịch sử nợ và cách từng phase đã trả.

Nguồn: `windagent_architecture_comparison_report.md`, `docs/refactor/baseline.md`.

## 1. File-size debt (5 failure + 5 warning)

Chính sách: `<400` healthy; `400–700` review; `700–1000` warning; `>1000` failure.
LOC được đếm bằng Rust `str::lines()`, cùng phương pháp với architecture gate.

### 1.1 Failure (>1000 LOC)

| File | LOC | Xử lý ở phase | Ghi chú |
|---|---:|---|---|
| `crates/wind-storage/src/repository.rs` | 2,500 | **P10 DONE** | xoá; tách thành `adapters/wind-adapters/src/persistence/**` (domain rows + repos) |
| `crates/wind-agent-runtime/src/service.rs` | 1,612 | **P03 DONE** | đã xoá; tách thành `facade/domain/execution/completion/termination/recovery/cancellation` |
| `crates/wind-storage/src/tool_repository.rs` | 1,411 | **P10 DONE** | xoá; tách vào `persistence/{tooling,security,verification}` |
| `crates/wind-tool-runtime/src/pipeline.rs` | 1,305 | **P06 DONE** | xoá; tách `pipeline/{mod,execution,ledger,reconcile,events}.rs` |
| `crates/wind-tool-runtime/src/process.rs` | 1,262 | **P06 DONE** | xoá; mechanics về `platform/wind-platform/src/process/` + `src/os/windows/` |
| `crates/wind-contracts/src/model.rs` | 1,215 | **P05/P11 DONE** | domain chuyển sang `core/model/wind-model/src/domain/`; file xoá ở P11, bridge còn explicit re-export |

### 1.2 Warning (700–1000 LOC)

| File | LOC | Xử lý ở phase |
|---|---:|---|
| `crates/wind-model-gateway/src/service.rs` | 968 | **P05 DONE** | crate thành re-export bridge; gateway tách vào `core/model/wind-model/src/application/{gateway,attempt}.rs` (gateway 539, attempt 354 LOC) |
| `crates/wind-providers/src/openrouter.rs` | 897 | **P05 DONE** | tách `openrouter_body.rs` + `openrouter_parse.rs`; adapter còn 272 LOC |
| `crates/wind-app/src/runtime.rs` | 846 | **P12 DONE** | xoá; phân rã thành `runtime/wind-runtime/src/{bootstrap,composition,facade,diagnostics}` (max file 489 LOC) |
| `crates/wind-providers/src/scripted.rs` | 731 | **P05 DONE** | tách `scripted_scenarios.rs`; adapter còn 307 LOC |
| `crates/wind-config/src/provider.rs` | 723 | **P10 DONE** | tách `provider/{mod,load,validate,tests}.rs` (max 305 LOC) |
| `crates/wind-agent-runtime/src/coding.rs` | 702 | **P03 DONE** | tách thành `execution/execution_loop.rs`, `execution/tool_step.rs`; max còn 512 LOC |

Quy tắc P01:

```text
existing debt   -> temporary PASS (architecture-debt.toml)
new >1000 file  -> FAIL
file lớn hơn baseline -> FAIL
```

## 2. Missing architecture gates (P01 tạo)

> **P01 DONE**: các file dưới đây đã tồn tại (commit P01). `architecture-debt.toml`
> là allowlist duy nhất; sáu suite chạy qua `cargo test -p wind-architecture-tests`
> và CI job `ci-architecture`. Xem `docs/refactor/migration-ledger.md` §P01.

Các file chưa tồn tại ở baseline P00:

```text
tests/architecture/dependency_direction.rs
tests/architecture/forbidden_imports.rs
tests/architecture/cyclic_dependencies.rs
tests/architecture/file_size.rs
tests/architecture/module_boundaries.rs
tests/architecture/public_surface.rs
architecture-debt.toml
docs/architecture/ai-navigation.md
```

Hiện chỉ có: `wind-cli deps check` (cargo metadata) + fixture
`tests/architecture/metadata.{valid,violation}.json` + source-pattern test cục bộ
trong `wind-contracts`, `wind-app`, `apps/cli`.

## 3. Dependency / boundary debt

### 3.1 `wind-cli deps check` đang FAIL — 6 vi phạm (pre-existing)

Đo ngày 2026-09-13 bằng `powershell -File scripts/check-deps.ps1 -SelfTest`:

```text
wind-agent-runtime -> wind-workspace   (forbidden internal edge)
wind-app -> wind-approval              (forbidden internal edge)
wind-app -> wind-policy                (forbidden internal edge)
wind-app -> wind-sandbox               (forbidden internal edge)
wind-app -> wind-tool-runtime          (forbidden internal edge)
wind-app -> rusqlite                   (forbidden external crate in foundation graph)
```

Đây là debt G04 để lại: dependency đã thêm vào `Cargo.toml` nhưng allowlist `POLICIES`
(`apps/cli/src/deps.rs`) chưa cập nhật. Checker tính cả dev-dependencies (không lọc `kind`).
Xử lý: P01 đưa vào dependency allowlist tạm thời; P06/P10/P12 loại bỏ; P13 allowlist = 0.

**P01 đã xử lý**: 6 vi phạm trên + `wind-tool-runtime -> rusqlite` (dev) được allowlist
trong `architecture-debt.toml` (`dependency_debt`), kèm `remove_by_phase`. Checker giờ
phủ toàn bộ crate `wind-*` (trước P01 bỏ sót `wind-policy`, `wind-approval`,
`wind-sandbox`, `wind-tool-runtime`), nên crate mới không còn lọt kiểm tra.

**P04 đã xử lý**: `wind-agent-runtime -> wind-workspace` được xoá — workspace handle
do `wind-app::AgentWorkspace` sở hữu, agent chỉ thấy `WorkspaceContext` port.

**P05 đã xử lý**: model capability (`wind-model-gateway` + `wind-model-catalog` +
`wind-contracts::model`) gom về `core/model/wind-model`; `wind-providers` chỉ còn
phụ thuộc `wind-model` + `wind-observability`. Credential được đảo qua port
`ports::CredentialResolver` (composition root implement trên `wind-secrets`), nên
core không còn phụ thuộc credential store — tránh cycle `wind-contracts ->
wind-model -> wind-secrets -> wind-contracts`. `IdKind`/`IdSource` chuyển về
`wind-kernel::identity`; `ChatMessage`/`ToolSchema` về `wind-model::domain`.
Toàn bộ debt file-size/module-boundary của P05 đã được xoá khỏi allowlist.

**P06 đã xử lý**: tool capability gom semantics về `core/tooling/wind-tooling`
(domain, validation, states, transition, budget, normalization); process/Win32
mechanics về `platform/wind-platform`; `wind-tool-runtime` thành adapter/bridge
với pipeline tách nhỏ. `file_size_debt` (`pipeline.rs`, `process.rs`),
`forbidden_import_debt` (`wind-tool-runtime` → `windows_sys`) và
`dependency_debt` (`wind-tool-runtime` → `rusqlite` dev) đã được xoá khỏi
allowlist; policy mới cho `wind-tooling` + `wind-platform`.

**P07 đã xử lý**: session capability gom lifecycle/recovery/history/snapshot về
`core/session/wind-session`; `wind-app` chỉ còn artifact recovery + composition
(`RecoverySummary` không đổi); `wind-session-runtime` thành re-export bridge.
`module_boundary_debt` (`wind-session-runtime/src/service.rs`) đã xoá khỏi
allowlist; policy mới cho `wind-session` (`wind-session-runtime` chỉ còn
`wind-session`).

**P08 đã xử lý**: context capability gom `wind-context-core` +
`wind-instruction-runtime` về `core/context/wind-context` (instruction +
history + budget + builder); hai crate cũ thành re-export bridge. Agent vẫn chỉ
dùng `ContextPort`; adapter map agent port → engine nằm ở
`wind-agent-runtime/src/adapters/context.rs`. Policy mới cho `wind-context`
(chỉ `wind-contracts`).

**P09 đã xử lý**: security capability gom `wind-policy` + `wind-approval` +
`wind-sandbox` semantics về `core/security/wind-security`
(`policy/{engine,config}`, `approval/runtime`, `sandbox/{profile,capability,preflight}`);
ba crate cũ thành re-export bridge. Win32 mechanics rời capability:
handle-relative file access/atomic replace về `wind-platform/src/filesystem/`,
sandbox probes về `wind-platform/src/os/capabilities.rs`, Credential Manager
primitives về `wind-platform/src/os/windows/credentials.rs` (wind-secrets chỉ
còn adapter naming/scheme). `wind-workspace` chuyển về
`core/workspace/wind-workspace` (crate name không đổi, Win32 `handle.rs` xoá).
`dependency_debt` (`wind-app` → approval/policy/sandbox),
`forbidden_import_debt` (workspace/secrets/sandbox → `windows_sys`) và
`module_boundary_debt` (approval/sandbox `service.rs`) đã được xoá khỏi
allowlist; policy mới cho `wind-security`, `wind-secrets` nhận `wind-platform`.
`ports/` và `risk/` của security chưa tạo: chưa có dependency thật cần đảo
(approval persistence thuộc P10), risk classification hiện chỉ là
`PolicyDecision.risky` trong `wind-contracts` (P11 phân loại owner).

**P10 đã xử lý**: DB mechanics rời persistence mapping — `wind-storage` giải thể
thành `platform/wind-platform/src/database` (bootstrap, transaction, reader,
migration, ownership, paths, error, fault, hash, `Storage` handle) +
`adapters/wind-adapters/src/persistence` (repository theo capability:
`identity`, `workspace`, `session`, `agent`, `events`, `model`, `tooling`,
`security`, `verification`, `artifacts`, `backup`). `repository.rs` và
`tool_repository.rs` bị xoá; mọi file adapter ≤ 415 LOC. `EventBus`/`EventPointer`
về `platform/messaging`; `wind-artifacts` hết `windows_sys` (liveness probe về
`wind_platform::os::process_alive`); `wind-config/src/provider.rs` tách nhỏ.
`crates/wind-storage` trở thành compatibility bridge tường minh (xoá ở P13).
Ba file-size debt (`repository.rs`, `tool_repository.rs`, `provider.rs`) và debt
`forbidden_import` của `wind-artifacts` đã được xoá khỏi allowlist.

**P11 đã xử lý**: contract crate được giải thể theo owner — wire envelopes,
`ContractError` và schema protocol về `protocol/wind-protocol`; policy/approval
contracts về `wind-security`;
`ToolExecutionReceipt`/`ToolExecutionContext` về `wind-tooling`; verification
contracts về `wind-agent::domain::verification`; model protocol schema về
`wind-model::schema`; deterministic fixtures về `crates/wind-fixtures`
(fixture exception). `crates/wind-contracts` chỉ còn explicit re-export +
2 wrapper compat (`tool::{canonical_arguments, arguments_hash}`) và
`schema::generate_all` aggregation tạm thời. Các port chết
(`ModelGateway`/`ToolExecutor`/`WorkerClient`) bị xoá khỏi production.
`wind-agent` không còn import `wind_contracts` (gate P11).

**P12 đã xử lý**: composition root chuyển về `runtime/wind-runtime`
(`bootstrap/`, `composition/`, `facade/`, `diagnostics/`); public surface là
`WindRuntime { agents, sessions, models, tools, artifacts }`. `wind-app` chỉ
còn explicit re-export (bridge), CLI chỉ phụ thuộc `wind-runtime` và đi qua
facade, `storage()`/gateway/gateway-internal không còn trên đường đi của client.
2 `dependency_debt` (`wind-app -> wind-tool-runtime`, `wind-app -> rusqlite`) và
`file_size_debt` (`wind-app/src/runtime.rs` 846 LOC) đã xoá khỏi allowlist;
tests G02–G04 chuyển về `runtime/wind-runtime/tests`. API pre-P12 vẫn tồn tại
tạm trong `composition/legacy.rs` cho tới P13 (khi bridge bị xoá và tests được
migrate sang facade).

**P13 đã xử lý (debt = 0)**: 21 bridge/legacy crate bị xoá
(`wind-domain`, `wind-contracts`, `wind-storage`, `wind-app`,
`wind-session-runtime`, `wind-context-core`, `wind-instruction-runtime`,
`wind-policy`, `wind-approval`, `wind-sandbox`, `wind-model-catalog`,
`wind-model-gateway`, `wind-providers`, `wind-artifacts`, `wind-secrets`,
`wind-observability`, `wind-config`, `wind-event-runtime`,
`wind-command-runtime`, `wind-tool-runtime`, `wind-agent-runtime`) → workspace
còn 15 member. Port inversion persistence hoàn tất cho session/security/
workspace (`ports::{SessionStore, SessionEventLog, ApprovalStore,
WorkspaceStore}` trong core; `Sqlite*Store` trong adapters). Physical adapters
(providers/tools/filesystem/secrets/agent/messaging) và platform modules
(configuration/observability) vào target layout. `composition/legacy.rs` +
alias `Runtime` bị xoá; mọi suite chạy qua facade. `architecture-debt.toml`
rỗng — file-size, dependency và legacy import allowlist đều không còn entry;
`check-deps.ps1 -SelfTest` PASS với 15 package.

### 3.2 Hạng mục khác

| Hạng mục | Trạng thái | Xử lý |
|---|---|---|
| `rusqlite` trong dev-deps | **resolved ở P12 cho `wind-app`** | tests persistence chuyển sang `runtime/wind-runtime/tests` (không cần `rusqlite` dev-dep); `wind-storage` chỉ còn test bridge, xoá cùng crate ở P13 |
| `windows-sys` chỉ nằm trong `platform/wind-platform` | **resolved ở P09/P10** | P06 chuyển launcher/AppContainer; P09 chuyển handle-relative filesystem, sandbox probes và credential primitives; P10 chuyển process-liveness probe khỏi `wind-artifacts` |
| Repository sở hữu business transition (`WHERE state IN ('CREATED','RUNNING')`) | **resolved ở P04** | `TurnStateMachine::transition` quyết định validity; repository chỉ CAS (`UPDATE ... WHERE state = ?` để bảo vệ race) |
| Port inversion cho persistence của session/security/workspace | **resolved ở P13** | `wind-session`/`wind-security`/`wind-workspace` sở hữu port + rows; `SqliteSessionStore`/`SqliteApprovalStore`/`SqliteWorkspaceStore` nằm trong `adapters/wind-adapters`; bridge `wind-storage` xoá |
| Physical adapters (`tools`, `providers`, `filesystem/artifacts`, `secrets`) | **resolved ở P13** | chuyển vào `adapters/wind-adapters/src/{tools,providers,filesystem,secrets}` theo tiền lệ P06; `wind-config`/`wind-observability` về `platform/wind-platform/src/{configuration,observability}`; không còn crate bridge |
| `wind-contracts` là god contract crate (baseline 4,401 LOC: kernel + DTO + event + command + policy + schema) | **resolved ở P11/P13** | P02 tách kernel; P05/P06 tách model/tool DTO; P11 tách protocol/security/agent/fixtures; P13 xoá hẳn bridge |
| `wind-domain` trộn kernel primitive + business vocabulary | **resolved ở P02/P13** | `wind-kernel` sở hữu identity/error/time/cancellation; P13 phân state vocabulary về từng owner (`core/agent`, `core/session`, `core/security`) và version contracts về `wind-protocol`; crate xoá |
| `wind-app` expose internal handles (`storage()`, `gateway()`, `model_catalog()`, ...) | **resolved ở P12/P13** | composition root chuyển về `runtime/wind-runtime`; public surface là 5 facade; `composition/legacy.rs` và `wind-app` đã xoá ở P13; CLI chỉ phụ thuộc `wind-runtime` |
| Agent truy cập trực tiếp `wind_storage::*` thay vì port | **resolved ở P04** | `wind-agent` chỉ phụ thuộc `ports/*`; adapter nằm ở compat `wind-agent-runtime` |
| Session recovery logic nằm trong `wind-app` | **resolved ở P07** | `SessionRecovery` về `core/session/wind-session/src/recovery/`; `wind-app` chỉ compose artifact scan + summary |
| Chưa có README/ARCHITECTURE cấp module | **resolved ở P13** | README/ARCHITECTURE có cho toàn bộ target layout: `core/*` (P02–P09), `platform/wind-platform` (P06–P13), `adapters/wind-adapters` (P10–P13), `runtime/wind-runtime` (P12/P13), `protocol/wind-protocol` (P11), `crates/wind-fixtures` (P11) |
| Compaction/memory implementation | ngoài scope | không tạo dummy implementation (P07/P08 ghi rõ) |

## 4. Điều kiện xoá debt

P13 yêu cầu `architecture debt = 0`, ngoại lệ chính thức:

```text
generated code
migration
fixture
static schema
```

**P13 DONE**: file-size allowlist, dependency allowlist và legacy import
allowlist đều đã xoá (không còn entry trong `architecture-debt.toml`). Chỉ còn
các exception chính thức nêu trên; vi phạm mới fail ngay qua 6 suite
`tests/architecture/*` và `wind deps check`.

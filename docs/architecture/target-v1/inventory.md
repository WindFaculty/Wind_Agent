# WA00.P1 — Inventory repository và ownership

Trạng thái: **in_progress** (P1). Revision nguồn: `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9` (branch `main`, dirty: `docs/README.md` modified; untracked `WindAgent_Target_Architecture_v1.{md,html}`, `docs/development/target-v1/`).
Run evidence: `artifacts/evidence/target-v1/WA00/20260917T144919Z-8bf74d5/`.
Phương pháp: `cargo metadata --no-deps`, code graph (WindAgent index, 12.736 nodes/55.660 edges), đọc file thật + grep; cây con `spikes/` nằm ngoài workspace nên không tính là package hoạt động.

---

## 1. Cargo workspace — packages, targets, features

17 workspace members. **Không package nào khai báo Cargo feature** (cột `features` rỗng trong metadata cho toàn bộ 17 package) — mọi target là mặc định.

| Package | Vị trí | Targets (lib/bin/test) | Ghi chú |
|---|---|---|---|
| wind-kernel | core/kernel/wind-kernel | lib + test `domain_contract`, `kernel_purity` | nền IDs/error/time/cancellation, không I/O |
| wind-agent | core/agent/wind-agent | lib + test `completion`, `turn_state_machine` | execution loop, turn state machine |
| wind-model | core/model/wind-model | lib + test `model_access_policy`, `model_contract`, `model_schema_drift`, `provider_reliability`, `stream_invariants` | gateway, routing, health, catalog |
| wind-tooling | core/tooling/wind-tooling | lib | semantics tool, không I/O |
| wind-session | core/session/wind-session | lib | session lifecycle + recovery |
| wind-context | core/context/wind-context | lib + test `context_assembly`, `context_pack`, `context_planner`, `evidence_foundation` | context pack/planner |
| wind-code-intelligence | core/intelligence/wind-code-intelligence | lib | domain index L1/L2 (không có test target riêng) |
| wind-security | core/security/wind-security | lib + test `policy`, `sandbox_preflight` | policy/approval/sandbox |
| wind-workspace | core/workspace/wind-workspace | lib + test `path_authority` | path authority, registry workspace |
| wind-platform | platform/wind-platform | lib + test `config_contract`, `handle_relative`, `log_contract`, `migrations`, `transactions` | SQLite/process/filesystem/OS/config/logging |
| wind-adapters | adapters/wind-adapters | lib + **28 test target** | persistence, providers, tools, filesystem, secrets, agent |
| wind-runtime | runtime/wind-runtime | lib + test `app_lifecycle`, `dependency_rules`, `durable_runtime`, `g03_chat`, `g04_e2e`, `g04_stabilization`, `p15_optimization`, `p19_context_pack`, `p20_verification_auto`, `p21_closed_loop` | composition root + facade |
| wind-protocol | protocol/wind-protocol | lib + test `contracts`, `dependency_rules`, `schema_drift` | envelope/receipt/wire |
| wind-fixtures | crates/wind-fixtures | lib + test `fixtures` | test doubles deterministic (dev-only) |
| wind-architecture-tests | crates/wind-architecture-tests | lib + 7 test trỏ `../../tests/architecture/*.rs` | guardrails (dev-only) |
| wind-router | crates/wind-router | lib + **bin `wind-router`** + 10 test | service router standalone (ADR-017) |
| wind-cli | apps/cli | lib + **bin `wind`** + **bin `wind-crash-helper`** + 19 test | CLI + helper crash test |

Bằng chứng target đầy đủ: `logs/cargo-targets.txt`. Điểm runner-discovery đáng lưu ý: 7 test của `wind-architecture-tests` **có** `[[test]] path = ../../tests/architecture/*.rs` trong Cargo.toml → file nằm ngoài crate vẫn được runner đăng ký (không phải file rời).

### Binary entrypoints

| Binary | Entry | Startup | Shutdown |
|---|---|---|---|
| `wind` | apps/cli/src/main.rs:2 → `wind_cli::run` (apps/cli/src/lib.rs:417) | `configure_debug` → `resolve_workspace_root` (apps/cli/src/workspace.rs) → dispatch; mọi lệnh durable đi qua `runtime_support::open_runtime` (apps/cli/src/runtime_support.rs:69) → `WindRuntime::open` (runtime/wind-runtime/src/composition/runtime_builder.rs:113) → `App::bootstrap_with` (bootstrap/app.rs:96) → mở storage + recovery (`RecoveryCoordinator::run`, composition/recovery.rs:65) → `reconcile_interrupted` (agent recovery/reconciliation.rs:13) → tool reconcile (`Tooling::reconcile`) → READY | `App::shutdown` (bootstrap/app.rs:225) và `Drop for App` (app.rs:272); nhánh `wind task/chat` đăng ký `ConsoleCancellation` (runtime/wind-runtime/src/interrupt.rs:8); exit code từ `run(cli)`; không có lệnh CLI shutdown riêng |
| `wind-router` | crates/wind-router/src/main.rs:45 | parse env `WIND_ROUTER_ADDR/TOKEN/DB/CONFIG/SCENARIO` → tokio runtime → `serve_scripted` \| `serve_production` (production.rs) → bind security check → `RouterService` (state.rs: khôi phục `Running → RecoveryRequired`, bump `owner_generation`) → axum serve (http.rs:159) | **Không có graceful-shutdown handler** (grep `shutdown|graceful|tokio::signal` trong crate = 0). Dừng theo default signal; lần start sau sweep store. Ghi finding cho WA01/WA03 |
| `wind-crash-helper` | apps/cli/src/bin/wind-crash-helper.rs:76 | mở `WindRuntime`, arm `WIND_FAULT_POINT`, cố ý abort tại fault point | Test tooling (G02-13); không phải runtime sản phẩm |

### Dependency edges (workspace-internal)

Đầy đủ tại `logs/dependency-edges.txt`. Tóm tắt cạnh quan trọng:

- `wind-cli` → `wind-runtime` duy nhất (facade-only, khớp ledger P12).
- `wind-runtime` → kernel, agent, model, tooling, session, context, code-intelligence (qua adapters), security, workspace, platform, protocol, adapters, router (+ `wind-fixtures` dev-only). Là composition root, fan-out lớn nhất.
- `wind-router` → adapters, agent, kernel, model (router dùng `ModelGatewayService` của wind-model; không fork logic).
- `wind-adapters` → kernel, agent, model, tooling, session, context, code-intelligence, security, workspace, platform, protocol (+ fixtures dev).
- `wind-architecture-tests` → `wind-cli`.
- Không có cạnh `dev` nào khác ngoài `wind-fixtures` trong adapters/router/runtime/security/session/workspace.

### Đối chiếu README vs thực tế (T1)

| Nguồn | Claim | Thực tế | Kết luận |
|---|---|---|---|
| README.md §Cấu trúc | Liệt kê 15 dòng package | Thiếu `core/intelligence/wind-code-intelligence` và `crates/wind-router`; mô tả apps/cli chỉ "version/doctor/config/schema/deps" | **stale** |
| README.md §đầu | "Giai đoạn hiện tại: Core V2 migration — P14" | Metadata có test tới `p33_windows_acceptance`, `p32_release_packaging`, router phase7 | **stale** (thấp, không sửa trong P1) |
| README.md §Vòng lặp | `scripts/lint|build|test|check|acceptance.ps1` tồn tại | Có thật: scripts/ có đủ 19 script, gồm các script trên | current |
| README.md §Quickstart | `cargo run -p wind-cli -- --version`, `doctor` | Package đúng tên `wind-cli`, bin `wind`; `doctor` có trong lib.rs:71 | current |
| tests/README.md | Trỏ `crates/wind-domain`, `crates/wind-contracts`, `crates/wind-config`, `crates/wind-observability`, `crates/wind-app`, `crates/wind-tool-runtime`, `crates/wind-agent-runtime`, `schemas/tests/` | Không còn crate nào trong workspace; target thật là `core/*`, `platform/*`, `adapters/*`, `runtime/*`, `protocol/*` | **stale — ưu tiên sửa ở WA02** |
| Target-v1 README §2 | "Một số đường dẫn trong tests/README.md trỏ layout cũ" | Xác nhận | confirmed |
| Target-v1 README §5 | "Test ở `tests/system/`" | `tests/system/` không tồn tại; tests/ có `architecture/`, `acceptance/`, `config/`, `contracts/` | claim sai vị trí, không phải bằng chứng test |

---

## 2. SQLite/migrations/tables (T3)

### Migrations

| File | Nội dung |
|---|---|
| migrations/sqlite/0001_initial.sql | principals, workspaces, sessions, turns, events, command_idempotency |
| migrations/sqlite/0002_task_agent_artifact_snapshot.sql | tasks, task_attempts, agents, agent_runs, artifacts, artifact_orphans, snapshots |
| migrations/sqlite/0003_model_gateway.sql | model_requests, model_usage, turn_messages, model_tool_calls |
| migrations/sqlite/0004_tool_runtime.sql | tool_operations, tool_attempts, tool_results, approval_requests, approval_decisions, verification_runs, file_checkpoints, process_registry |
| migrations/sqlite/0005_working_set.sql | working_sets |

Runner: platform/wind-platform/src/database/migration.rs — forward-only, SQL **embedded bằng `include_str!`** (không drift với repo), checksum SHA-256 chống sửa migration đã phát hành, mỗi migration một transaction. Bảng điều khiển `schema_versions` do runner tạo (`CREATE TABLE IF NOT EXISTS`), không nằm trong file migration.

**Số bảng thực tế: 26 bảng ứng dụng** trong `wind.db` (đếm từ `CREATE TABLE` trong 5 file migration — bằng chứng `logs/migration-tables.txt`), cộng `schema_versions` = 27. Khớp con số 26 mà kế hoạch yêu cầu không hardcode, nhưng phải ghi rõ 26 là số bảng *trong wind.db*, không phải tổng số bảng của hệ thống.

### Store phụ (schema tạo runtime, không qua migration runner)

| Store | Bảng | Owner | File |
|---|---|---|---|
| `.wind/state/provider_health.db` | provider_health | adapters | adapters/wind-adapters/src/providers/health_store.rs:48 |
| `router.db` (WIND_ROUTER_DB) | router_requests, router_attempts, router_events, router_ownership | wind-router | crates/wind-router/src/persistence/schema.rs |
| `.wind/intelligence/` (index) | packages, files, symbols, calls, imports, impls, refs, module_decls, documentation, configs, tests, meta | adapters | adapters/wind-adapters/src/intelligence/persistence/store.rs |
| `.wind/runtime/writer.lock.db` | owner (lock `BEGIN EXCLUSIVE`) | platform | platform/wind-platform/src/database/ownership.rs |

Tổng bảng toàn hệ thống (kể cả schema phụ): 27 + 1 + 4 + 12 + 1 = **45**.

### Writers theo bảng (T3)

Từ điển writer đầy đủ: `logs/table-writers.txt`. Các nhóm chính (file → bảng):

- `adapters/wind-adapters/src/persistence/`:
  - identity.rs → principals; workspace.rs → workspaces
  - session/repository.rs → sessions; session/snapshot.rs → snapshots
  - events/event.rs → events; events/idempotency.rs → command_idempotency
  - agent/turn.rs → turns (+turn_messages); agent/task.rs → tasks/task_attempts; agent/repository.rs → agents/agent_runs; agent/working_set.rs → working_sets
  - model/request.rs, model/tool_call.rs, model/usage.rs → model_requests / model_tool_calls / model_usage
  - tooling/operation.rs, attempt.rs, result.rs, checkpoint.rs, process.rs → tool_operations / tool_attempts / tool_results / file_checkpoints / process_registry
  - security/approval.rs → approval_requests / approval_decisions
  - verification.rs → verification_runs
  - artifacts.rs → artifacts / artifact_orphans
- `crates/wind-router/src/persistence.rs` → 4 bảng router.
- `platform/wind-platform/src/database/ownership.rs` → owner; migration.rs → schema_versions.

### Event sources

- `events` (append-only, unique `(session_id, sequence)`): writer adapters/persistence/events/event.rs:25; đọc theo cursor `read_after` (event.rs:72), `last_sequence`.
- `EventBus` in-process: platform/wind-platform/src/messaging/bus.rs; publisher `EventBusPublisher` (adapters/wind-adapters/src/agent/events.rs:9) do `AgentRuntime` nhận qua composition (providers.rs:370); ghi durable song song qua `EventStore`.
- `router_events`: append-only SSE cursor `(request_id, seq)` — crates/wind-router/src/persistence.rs + state.rs.
- Event phát ra từ: agent (`turn.*`, `model.request.*`, `model.tool.*`), tool pipeline (`tool.*` — adapters/tools/pipeline/events.rs), session/workspace/artifact services.
- Không có event-source loại khác (không message queue ngoài bus in-process + SSE router).

### Artifact store

- Bytes: `adapters/wind-adapters/src/filesystem/artifacts.rs` (`ArtifactStore::write/inspect/list_for_session/scan_orphans`), storage root `.wind/artifacts` (platform/wind-platform/src/database/paths.rs:68), atomic write + `handle_relative` (platform/.../filesystem/handle_relative.rs).
- Metadata: bảng `artifacts`, `artifact_orphans`.
- Spill output tool lớn: `SpillAdapter` (runtime/wind-runtime/src/composition/adapters.rs:55) ghi artifact với provenance `operation:<id>:attempt:<n>`; grace mặc định 300s (`options.artifact_grace`).
- Recovery: scan orphan trong `RecoveryCoordinator::run` bước 1 (composition/recovery.rs:82).

### Config

- Loader: platform/wind-platform/src/configuration/loader.rs (layer global → workspace → profile). File: `wind.toml`, `logging.toml`, `providers.toml`, `agents.toml`, `tools.toml`, `policy.toml`, `sandbox.toml`; repo `config/` chứa bản thật + `.example`; global dir qua `WIND_GLOBAL_CONFIG_DIR`.
- Validation chống secret trong config: platform/wind-platform/src/configuration/secret.rs (chặn key `api_key`/`token`/... và value tiền tố `sk-`, `Bearer `...).

### Secret references

- `adapters/wind-adapters/src/secrets/`: `reference.rs` (SecretRef), `store.rs` (LayeredSecretStore), `os_store.rs` + platform/wind-platform/src/os/windows/credentials.rs (Windows Credential Manager), `value.rs` (SecretValue redacted).
- Provider instance giữ `credential_ref` (không giá trị); resolve qua `SecretStoreCredentialResolver` (runtime/composition/providers.rs:87). CLI `wind auth set|status|remove` (apps/cli/src/commands/auth.rs).
- Env: `WIND_CREDENTIAL_NAMESPACE` (namespace credential), fallback dev `OPENROUTER_API_KEY`; router production giữ credential phía service (ADR-017), attempt log chỉ có `credential_ref`.
- Danh sách env var thật: `logs/env-vars.txt` (WIND_ROUTER_URL/ADDR/TOKEN/DB/CONFIG/SCENARIO, WIND_GLOBAL_CONFIG_DIR, WIND_SCHEMA_WRITE, WIND_FAULT_POINT, WIND_SHUTDOWN_DEADLINE_MS, WIND_LIVE_MODEL, WIND_LIVE_MAX_OUTPUT_TOKENS, WIND_ROUTER_LIVE_EVIDENCE_DIR, G04_REQUIRE_NETWORK_PROBE...).

---

## 3. Ownership state machine / table group (gate P1)

| State machine / table group | Owner hiện tại | Writer/đường ghi | Mức chắc chắn |
|---|---|---|---|
| App lifecycle (BOOTSTRAPPING→READY→SHUTTING_DOWN→STOPPED/FAILED) | wind-runtime `AppState` (bootstrap/lifecycle.rs:13) | bootstrap/app.rs:92–248 + Drop | confirmed |
| Session (CREATED/ACTIVE/PAUSED/COMPLETED/CANCELLED, archived_at) | wind-session `SessionService` (core/session/wind-session/src/lifecycle/) | adapters/persistence/session/repository.rs; command handler runtime/composition/session_commands.rs | confirmed |
| Turn (CREATED/RUNNING/WAITING_MODEL/WAITING_TOOL/COMPLETED/FAILED/CANCELLED + phase WAITING_APPROVAL) | wind-agent `TurnStateMachine` (domain/turn_state.rs:78) | adapters/persistence/agent/turn.rs; finalize `termination/termination_policy.rs:50` | confirmed |
| Model request (REQUESTED/DISPATCHED/COMPLETED/FAILED/INTERRUPTED) | wind-agent `TurnRepository` port + wind-model domain | adapters/persistence/model/request.rs; agent ports/turn_repository.rs | confirmed |
| Tool operation (DISPATCHING→…→terminal, OUTCOME_UNKNOWN) | wind-tooling domain + `ToolPipeline` (adapters/tools/pipeline/mod.rs:191) | persistence/tooling/operation.rs; transition wind-tooling; reconcile pipeline/reconcile.rs | confirmed |
| Approval (PENDING/APPROVED/DENIED/EXPIRED) | wind-security `ApprovalService` | persistence/security/approval.rs | confirmed |
| Verification (PASSED/FAILED/INCONCLUSIVE) | wind-agent `VerificationState` + `VerificationRunner` (verification/runner.rs:47) | persistence/verification.rs | confirmed |
| Working set (theo turn) | wind-agent `WorkingSetTracker` (execution/working_set_tracker.rs) + wind-context `WorkingSet` | persistence/agent/working_set.rs (P19.3) | confirmed |
| Router request (Queued/Running/WaitingRetry/Succeeded/Failed/Cancelled/Expired/RecoveryRequired) | wind-router `RequestRegistry` (state.rs) | crates/wind-router/src/persistence.rs | confirmed |
| Task / Agent / AgentRun (tasks, agents, agent_runs, task_attempts) | **unknown** — chỉ thấy writer `seed_turn_fixture` (wind-session/src/lifecycle/fixture.rs:15) gọi từ `wind debug seed-turn` (facade sessions.rs; CLI commands/debug.rs:21) | `TaskRepository.update_state` (adapters/.../agent/task.rs:78) **không tìm thấy caller trong workspace** | unknown → xác minh WA01 bằng runtime trace + đọc test p28/p29; không kết luận "không dùng" |
| Principal/Workspace registry | wind-workspace `WorkspaceService` (core/workspace/wind-workspace/src/lib.rs) | persistence/identity.rs, persistence/workspace.rs | confirmed |
| Artifact lifecycle | adapters `ArtifactStore` (filesystem/artifacts.rs) | persistence/artifacts.rs + filesystem | confirmed |
| Code intelligence index | adapters `WorkspaceIntelligence` (intelligence/workspace/mod.rs) | intelligence/persistence/store.rs | confirmed |
| Provider health | xem §4 — hai store | adapters/providers/health_store.rs (SQLite) + wind-model/routing/health/store.rs (in-memory) | có hai owner ghi (dưới đây) |

Owner của process/tool ledger: `ProcessManager` (platform/process) + `process_registry`; reconcile lúc startup `Tooling::reconcile`.

---

## 4. Implementation cạnh tranh (T4)

| Khu vực | Implementation A (đang gọi?) | Implementation B (đang gọi?) | Phân loại | Owner đích / ghi chú |
|---|---|---|---|---|
| Gateway/router retry | Gateway in-process `ModelGatewayService` + `RetryPolicy` (`core/model/wind-model/src/application/{gateway,dispatch,attempt}.rs`, `routing/backoff.rs`) — **active mặc định** (không env router) | Router service `crates/wind-router/src/router.rs` retry request-level (`schedule_retry`, `sleep_backoff`, `timeout.rs`) — **active khi** `WIND_ROUTER_URL/ADDR` (composition/providers.rs:317–331) | **cả hai active theo cấu hình**; router vẫn dựng gateway có RetryPolicy bên trong (production.rs:628,660) ⇒ retry hai tầng khi router bật | ADR-017 §3.5(4) yêu cầu "loại bỏ retry 2 tầng": RetryPolicy/health/cooldown chỉ còn hiệu lực trong service. WA01 phải chốt; **không tạo retry policy thứ ba** |
| Provider health | `InMemoryProviderHealthStore` (wind-model/routing/health/store.rs:106) — mặc định trong router service (production.rs:485) | `SqliteProviderHealthStore` (adapters/providers/health_store.rs:48) — runtime in-process dùng, `.wind/state/provider_health.db` | **hai store hoạt động** ở hai composition; cùng trait `ProviderHealthStore` | Target §L310: gom về authority router sau khi bỏ legacy path; giai đoạn chuyển tiếp cấm hai owner ghi policy cạnh tranh |
| Verdict (quyết định hoàn thành) | `CodingLoop::try_complete` + `VerificationRunner` (`is_pass`, domain/verification.rs:108) — active | Hệ quả terminal: `TurnOutcome` (execute_turn.rs:24), `CodingOutcome` (execution_loop.rs:61), exit code CLI `exit_for_turn` (chat.rs:440) | nhiều tầng verdict; chưa có `CompletionVerdict` của kiến trúc đích (status/criteria_results/evidence_refs/unverified_items/remaining_risks) | WA01 owns "completion verdict"; ghi nhận các điểm quyết định hiện tại để test S01/S02/S09 |
| Recovery | `RecoveryCoordinator` (runtime/composition/recovery.rs:62) — startup, gọi `SessionRecovery` (wind-session) + artifact scan | (a) agent `reconcile_interrupted` (recovery/reconciliation.rs:13); (b) tool `Tooling::reconcile` (adapters/tools/pipeline/reconcile.rs); (c) router sweep `Running→RecoveryRequired` (wind-router state.rs) | nhiều recovery theo scope, thứ tự startup G02 §17 do runtime điều phối | WA01-T02/S02; cần map crash window/router recovery (S02) |
| Path authority | `wind-workspace` (`resolve_context`, `PathResolver`, `resolve_read/resolve_write` — authority.rs) — active cho tool pipeline | `wind_platform::filesystem::handle_relative` (handle-relative read/write/verify) + `wind-security::sandbox::preflight` (`path_authority_only`) — mechanics sau khi root đã validate | **phân tầng hợp lệ theo thiết kế** (P09), không phải hai source-of-truth; cần test S06 (stale file) | WA01-T03; giữ invariant: `cwd` không bao giờ thành authority |

---

## 5. Unknown / lỗ hổng inventory (cách xác minh)

1. **Writer production của `tasks`/`agents`/`agent_runs`/`task_attempts`** — chỉ thấy fixture seeding. Xác minh: chạy `wind task`/`chat` rồi query DB fixture; grep `TaskRepository::insert` callers ở WA01.
2. **`TaskRepository.update_state`** không có caller trong workspace. Xác minh: `rg "update_state"` + test `p28/p29`; nếu vẫn không có, đánh dấu dead-suspect (không xóa ở WA00).
3. **`wind-router` không có graceful shutdown** — kill giữa sweep/prune/request có thể để trạng thái phụ thuộc recovery sweep. Xác minh ở WA01 (S02/S15) và WA03 (host supervisor).
4. **`wind-adapters` là god-package** (948 graph nodes, 28 test target) — nhiều test có thể cần Windows sandbox/hardware/live provider (`windows_sandbox`, `provider_fault_matrix`, `scripted_matrix`, `router_live_smoke`). P2 phải tách suite offline/Windows/live.
5. **`docs/contracts/cli.md` vs CLI thật** chưa diff đầy đủ (20+ subcommand). P2 chạy `wind --help` ghi baseline.
6. **Cây `spikes/`** có 8 bin `main` ngoài workspace (không thuộc build) — code graph index chúng; không tính vào inventory sản phẩm.
7. **`docs/refactor/migration-ledger.md`** dừng ở P18/P19 và nhắc nhiều crate bridge đã xóa (P13). Giữ nguyên lịch sử; WA02 quyết định archive.

---

## 6. Danh sách tài liệu stale (đầu ra P1)

| Tài liệu | Mức | Hành động đề xuất |
|---|---|---|
| `tests/README.md` | stale nặng — trỏ ≥7 crate không tồn tại, `schemas/tests/` không tồn tại | Sửa ở PR đầu WA02 (kèm runner catalog mới); WA00 chỉ ghi nhận |
| `README.md` (root) | stale vừa — cấu trúc thiếu code-intelligence + wind-router; phase nói P14 | Sửa sau khi WA00 chốt baseline (P4) |
| `docs/refactor/migration-ledger.md` | stale như bản đồ layout (lịch sử P00–P19) | Không viết lại lịch sử; archive/chuyển khi WA02 |
| `docs/architecture/ai-navigation.md` | chưa audit trong P1 | P2/P3 kiểm chứng, không kết luận trước |
| Root-level: `Done_MVP_Wind_agent.md`, `wind_agent_v4.md`, `wind_agnet_v2.md`, `wind+agent_v3.md`, `doc.md`, `g00.md`–`g04.md`, `WIND_AGENT_RUNTIME.md`, `windagent_*.md` | claim cũ, chưa audit | Coi là claim; chỉ nguồn kiến trúc đích `WindAgent_Target_Architecture_v1.md` là chuẩn WA00 |

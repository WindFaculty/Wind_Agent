# WA00.P1 — Contract map (API, caller/callee, compatibility)

Nguồn: inventory P1 + code graph. Revision: `8bf74d5`. Mọi đường dẫn là file thật đã đọc ở P1; symbol ghi kèm dòng khi cần định vị.

---

## 1. CLI → runtime facade

`wind` bin (apps/cli/src/main.rs:2) → `wind_cli::run` (apps/cli/src/lib.rs:417) → `RuntimeArgs` → `open_runtime` (apps/cli/src/runtime_support.rs:69) → `WindRuntime` (runtime/wind-runtime/src/composition/runtime_builder.rs:99). Facade-only: CLI không import core/adapters.

| CLI command | Facade gọi | Ghi chú |
|---|---|---|
| `doctor` | `diagnostics::doctor::run` (không mở runtime đầy đủ) | read-only |
| `setup`, `auth set/status/remove` | `runtime.models.set_credential/delete_credential/has_credential/credential_backend` | setup còn ghi config |
| `config check/show/set` | platform configuration loader trực tiếp | không qua facade |
| `schema generate/check` | wind_protocol schema generation | drift gate |
| `session *` | `runtime.sessions.{create_for_workspace,start,pause,resume,complete,cancel,fork,archive,show,list,history}` | command receipt |
| `artifact put/inspect/scan` | `runtime.artifacts.{put,inspect,scan_orphans}` | |
| `backup create/inspect/restore` | `runtime.artifacts.backup_create` + wind_adapters::persistence::backup | |
| `chat` (interactive) | `runtime.agents.chat` (khi `coding=false`) hoặc `coding_task` (bare `wind`) | chat.rs:515 |
| `run "<prompt>"` | `runtime.agents.coding_task` (chat.rs:483) + `drive_outcome` (tooling.rs:422) | coding loop |
| `task` | `runtime.agents.coding_task` / `resume_coding` (tooling.rs:315) | kèm approval/resume |
| `cancel <turn>` | `runtime.agents.cancel_turn` | in-process signal hoặc durable command |
| `models`, `providers`, `usage` | `runtime.models.{catalog,providers_config,usage_totals,...}` | |
| `tools`, `approvals`, `approve` | `runtime.tools.{schemas,pending_approvals,decide}` | |
| `router *` | `wind_router::RouterAdmin` HTTP client (commands/router.rs:47) | không mở WindRuntime |
| `deps check` | `apps/cli/src/deps.rs` + cargo metadata | maintainer |
| `debug seed-turn/project/startup` | `runtime.sessions.{seed_turn_fixture,projection,snapshot_create}` | hidden maintainer |

Exit code contract: `apps/cli/src/lib.rs:24` (0/2/10/11/12/13/14/20/70) ánh xạ trong `runtime_support::exit_for_receipt:103` và `exit_for_code:192`.

## 2. Trace coding task (T2) — CLI → runtime → agent → model/router → tool → receipt → verification → terminal

| # | Quyết định | File/symbol |
|---|---|---|
| 1 | Parse CLI, resolve workspace, dispatch `run`/`task` | apps/cli/src/lib.rs:417 `run`; apps/cli/src/workspace.rs `resolve_workspace_root` |
| 2 | Mở runtime, guard cấu hình, tạo/attach session, CancelToken | runtime_support.rs:69 `open_runtime`; runtime_support.rs:47 `ensure_configured`; commands/chat.rs:271 `create_session` |
| 3 | Submit turn + chạy coding loop | runtime/wind-runtime/src/facade/agents.rs:139 `AgentFacade::coding_task` |
| 4 | Resolve workspace authority + refresh tool index | `resolve_workspace_context` (RuntimeCore); adapters tools pipeline `refresh_for_task` |
| 5 | Dựng command `turn.submit`, ghi durable + idempotency | `core.commands.build_command` (composition/core_modules.rs) → `CommandDispatcher::execute` (core_modules.rs:92) → `CommandRuntime::execute` (adapters/messaging/command_runtime.rs:97) → `ChatCommandHandler` (runtime/composition/chat_commands.rs:21,166) |
| 6 | **Receipt** trả về (Accepted/Duplicate/Conflict/Rejected) + `turn_id` | protocol/wind-protocol/src/receipt.rs:37 `CommandReceipt`; facade `turn_id_from_receipt` (agents.rs:242) |
| 7 | Vòng coding: budget/cancel, phase context, một model step | wind-agent/src/execution/execution_loop.rs:260 `CodingLoop::run`; `check_budget:539`; `next_phase:177` |
| 8 | Model step TX1 (REQUESTED + turn RUNNING) | execution/model_step.rs:115 `start_model_step` → `TurnRepository::start_model_step` (ports/turn_repository.rs:323) |
| 9 | TX2 (DISPATCHED) trước transport | model_step.rs:159 `dispatch_model_step`; không gọi provider nếu turn terminal |
| 10 | Stream model qua `ModelPort` | model_step.rs:189 `stream_model_step` → ports/model_port.rs:138 `ModelPort::stream` |
| 11a | **In-process gateway** (mặc định) | adapters/wind-adapters/src/agent/model.rs:31 `GatewayModelPort` → `ModelGatewayService` (wind-model/application/gateway.rs) → candidate/attempt/health (routing/{candidate,health}.rs, application/attempt.rs) → `ProviderAdapter` (adapters/providers/openrouter.rs) |
| 11b | **Standalone router** (khi `WIND_ROUTER_URL/ADDR`) | crates/wind-router/src/client.rs:693 `RouterModelPort::stream` → REST/SSE → crates/wind-router/src/router.rs dispatch loop → cùng gateway bên trong service |
| 12 | Commit response/failure + usage | execution/response_commit.rs / failure_commit.rs; `model_usage`, `turn_messages`, `model_tool_calls` |
| 13 | Tool batch: duplicate/gate/budget | execution/tool_step.rs:72 `execute_tool_batch`; mutation gate ports/mutation_gate.rs; DuplicatePolicy execution/duplicate_calls.rs |
| 14 | Dispatch tool qua pipeline duy nhất | runtime/composition/adapters.rs:127 `DispatchAdapter::dispatch_call` → adapters/tools/pipeline/mod.rs:191 `ToolPipeline::dispatch` |
| 15 | Authority/policy/approval/sandbox trước side effect | wind-workspace `ResolvedWorkspaceContext` → `PolicyEngine` (wind-security) → `ApprovalService` → `SandboxService`; persist DISPATCHING (persistence/tooling/operation.rs) → `Tool::execute` (adapters/tools/concrete/*) |
| 16 | Tool result/receipt + audit + working set | persistence/tooling/{result,attempt}.rs; pipeline/ledger.rs; execution/working_set_tracker.rs; persistence/agent/working_set.rs |
| 17 | **Verification** quyết định hoàn thành | execution_loop.rs:569 `try_complete` → `resolve_verification` (verification/targeted.rs:17) / `command_plan` (verification/plan.rs:145) → `VerificationRunner::run` (verification/runner.rs:47) → persist `verification_runs` (adapters/persistence/verification.rs) |
| 18 | **Terminal** turn + outcome | termination/termination_policy.rs:50 `finalize_turn` (COMPLETED/FAILED/CANCELLED, terminal event); `CodingOutcome` (execution_loop.rs:61) |
| 19 | CLI render + exit code | commands/tooling.rs:422 `drive_outcome` → `present_completed:610`/`print_report:665`; exit `13` khi verification fail, `11` khi waiting approval |

## 3. Model port contract & compatibility

- Một trait duy nhất: `wind_agent::ports::model_port::ModelPort` (ports/model_port.rs:127). Hai implementation:
  - `GatewayModelPort` (adapters/agent/model.rs) — mặc định.
  - `RouterModelPort` (wind-router/client.rs) — chọn khi `WIND_ROUTER_URL` hoặc `WIND_ROUTER_ADDR` (runtime/composition/providers.rs:64 `resolve_router_endpoint`, :317–331). Khi router bật, gateway in-process **vẫn được dựng** cho diagnostics/"legacy comparison path" (providers.rs:313–316) nhưng không phải route của agent.
- Hợp đồng service (ADR-017): `POST/GET /v1/model-requests`, `GET .../events?after_seq`, `POST .../cancel`, `/v1/meta`, `/metrics`, `/health/live|ready` (crates/wind-router/src/http.rs:159). Auth: `Authorization: Bearer <WIND_ROUTER_TOKEN>`, version header `x-wind-router-api`.
- Compatibility: không Cargo feature; chuyển route bằng env/config runtime. Không có shim mã nguồn cho model port (hai impl cùng tồn tại có chủ đích — ADR-017 §3.5).
- Streaming vocabulary giữ nguyên: SSE frame serialize `ModelStreamEvent` canonical; `GatewayConsumer`/`CliConsumer`/`TaskConsumer` không đổi khi chuyển route.

## 4. Tool/approval contract

- Pipeline duy nhất: `canonical call → schema → operation → workspace authority → policy → approval → sandbox → revalidate → persist DISPATCHING → execute → persist receipt → audit` (adapters/tools/pipeline/mod.rs:1–16).
- `DISPATCHING` ghi trước side effect ⇒ crash chỉ có thể resolve `OUTCOME_UNKNOWN`, không replay mù (reconcile: pipeline/reconcile.rs; test tool_pipeline).
- Approval: pending trong `approval_requests`, quyết định trong `approval_decisions`; resume bằng `wind task --turn ... --resume-operation ...` (commands/tooling.rs:346; facade `resume_coding` agents.rs:193). Non-TTY không bao giờ block (exit 11).
- Verification dùng **cùng pipeline** qua synthetic call (verification/runner.rs:112–140) — không có executor thứ hai.

## 5. Persistence contracts (writer → table → reader chính)

| Table group | Writer | Reader/consumer chính |
|---|---|---|
| principals, workspaces | adapters/persistence/{identity,workspace}.rs | wind-workspace WorkspaceService |
| sessions, snapshots | persistence/session/{repository,snapshot}.rs | SessionService/SnapshotService, `wind session show/history` |
| turns, turn_messages | persistence/agent/turn.rs | AgentRuntime, coding loop |
| events, command_idempotency | persistence/events/{event,idempotency}.rs | replay `wind session history`, projection rebuild |
| model_requests, model_usage, model_tool_calls | persistence/model/*.rs | agent step, `wind usage`, recovery interrupt |
| tool_operations, tool_attempts, tool_results, file_checkpoints, process_registry | persistence/tooling/*.rs | ToolPipeline, reconcile, `wind tools` |
| approval_requests, approval_decisions | persistence/security/approval.rs | ApprovalService, `wind approvals/approve` |
| verification_runs | persistence/verification.rs | VerificationRunner, CLI summary |
| artifacts, artifact_orphans | persistence/artifacts.rs | ArtifactStore, recovery scan, `wind artifact` |
| working_sets | persistence/agent/working_set.rs | WorkingSetTracker (resume P19.3) |
| tasks, task_attempts, agents, agent_runs | **chỉ fixture** `seed_turn_fixture` (wind-session/lifecycle/fixture.rs:15) qua `wind debug seed-turn` | projection/`wind session show`; production writer unknown (xem inventory §5) |
| schema_versions | platform database/migration.rs | migration runner |
| provider_health (db riêng) | adapters/providers/health_store.rs | gateway routing (in-process runtime) |
| router_* (db riêng) | wind-router/persistence.rs | RouterService, admin API, SSE |
| intelligence tables (db riêng) | adapters/intelligence/persistence/store.rs | code index tools, planner, mutation gate |

## 6. Event contract

- `events` append-only với `(session_id, sequence)` unique; `EventSpec`/`EventPointer` (wind-agent/events.rs) là vocabulary chung; publish qua `EventStorePublisher` (adapters) và `EventBus` in-process (platform/messaging/bus.rs).
- Terminal turn event do `termination_policy.rs:64 terminal_event_kind(state)` chọn; chỉ emit khi compare-and-set thực sự đổi trạng thái.
- Router có event log riêng (`router_events`) với cursor SSE — không trộn vào `events`.

## 7. Consumer checklist khi đổi contract (dùng cho WA01/WA02)

- Đổi `ModelPort`: consumers = `AgentRuntime` (model_step.rs), `wind-router` client tests, `apps/cli` (gián tiếp qua runtime), `wind-fixtures` scripted provider.
- Đổi tool pipeline: consumers = agent tool_step, VerificationRunner, CLI `tools/approvals`, spill adapter, reconcile.
- Đổi receipt/exit code: consumers = mọi command CLI + tests `cli_contract`, `p22_cli_contract`, `p27_coding_ux`.
- Đổi schema/migration: consumers = platform `migrations`/`transactions` tests, adapters persistence, recovery, `wind backup/restore`.
- Đổi router HTTP: consumers = `RouterModelPort`, `RouterAdmin`, scripts `router-live-smoke.ps1`, tests phase7.

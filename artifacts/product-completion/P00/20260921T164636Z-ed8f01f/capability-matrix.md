# WindAgent P00 — Capability Matrix (production reachability)

- **Repo**: `D:\code_ca_nhan\WindAgent` (Windows, Rust workspace)
- **Commit under audit (HEAD)**: `410180e103d010126f915ee9679e662ea1ad5d2b` ("feat(scripts): add background suite runner with per-category deadlines (P00)")
- **Plan baseline commit for this phase**: `ed8f01f07102d49e8f99c20b63dec6104814cfb0` (P00 artifact folder name)
- **Working tree at audit time**: clean except untracked `artifacts/product-completion/`
- **Method**: read-only source trace from `apps/*` binaries through `runtime/wind-runtime` composition to capability crates; `cargo tree -p wind-host -e normal` / `-p wind-cli -e normal` / `-p wind-runtime -e dev` (all `--locked --offline`) to establish the real production dependency closure; test-target inventory from `Cargo.toml [[test]]` blocks and `tests/` trees. No test was executed for this document; "test class" is derived from how the test code runs.
- **Canonical catalog**: `docs/architecture/capability-catalog.json` (`capability_count: 19`, line 570). The catalog is usable but coarse: it collapses 9 integration crates into one `integrations` capability and does not include `schedule`, `course`, `film`, `capture`, `mcp`, `meshy`, `blender`, `vscode`, `unity`, `unreal`, `research`, `release/installer` as separate ids. This matrix keeps the 19 catalog ids and adds the missing product areas explicitly.

---

## 0. How to read this document

### 0.1 Reachability verdicts

| Verdict | Meaning |
|---|---|
| `PRODUCTION_REACHABLE` | A shipped binary (`wind`, `wind-host`, `wind-desktop`, `wind-router`, `wind-supervisor`) or a shipped script (`scripts/install.ps1`, `scripts/package.ps1`) reaches this capability through the normal dependency graph at HEAD. |
| `DEV_OR_TEST_ONLY` | Capability exists as real library code (possibly linked into the host closure) but has **no call path from any shipped binary**; only test targets / library consumers reach it. |
| `FIXTURE_ONLY` | The only implementation that exists is a deterministic test double (`*fixture.rs`, `integration.toml: backend = "fixture"`). No native backend exists at all. |
| `ABSENT` | No implementation found in the repository. |
| `UNKNOWN` | Not determinable from static reading; the deciding check is stated. |

"Linked" is not the same as "reachable": `cargo tree -p wind-host -e normal` at HEAD contains `wind-capture`, `wind-integration-meshy`, `wind-integration-sdk`, `wind-evaluation`, `wind-evolution`, `wind-memory`, `wind-skills`, but **no code in the host call path invokes them**. Link-only rows are `DEV_OR_TEST_ONLY` and the missing call path is stated in each row.

### 0.2 Test classes

| Class | Definition |
|---|---|
| `CONTRACT` | In-process test over library code with fake/in-memory/deterministic ports (`crates/wind-fixtures` or crate-local doubles). No product binary, no external process. |
| `PROCESS` | Spawns a real product binary (`CARGO_BIN_EXE_wind`, `CARGO_BIN_EXE_wind-host`, `CARGO_BIN_EXE_wind-router`, plugin child) and asserts on process behavior. |
| `NATIVE` | Exercises a real OS facility (named pipe + DACL, AppContainer/job object, real FFmpeg executable) rather than a mock. |
| `LIVE` | Requires a real external tool/service/credential (OpenRouter key, Blender, Unreal, Unity editor, FFmpeg on `PATH`). Many are `#[ignore]` or conditional. |
| `PRODUCT` | Runs the installed/packaged artifact (`install.ps1` output, `dist/` archive). |

---

## 1. Production host wiring model (the load-bearing facts)

### 1.1 Shipped binaries and their entrypoints

| Binary | Crate | Entrypoint |
|---|---|---|
| `wind` | `apps/cli` | `apps/cli/src/main.rs` → `apps/cli/src/lib.rs:441` dispatch → per-command modules |
| `wind-host` | `apps/host` | `apps/host/src/main.rs:15` → `apps/host/src/lib.rs:89` (`run`) → `WindRuntime::open` (`:98`) → `RuntimeControl::new` (`:100`) → `ControlServer` (`:105`) → named-pipe accept loop (`:108`, `:128`) |
| `wind-desktop` | `apps/desktop` | `apps/desktop/src/main.rs:76` → `run_probe` (`:91`) or `run_control` (`:110`, control client only) |
| `wind-router` | `services/router/wind-router` | `services/router/wind-router/src/main.rs:46` → production backend (`:69`) or scripted backend (`:99`) |
| `wind-supervisor` | `apps/supervisor` | `apps/supervisor/src/main.rs:24` → `wind_supervisor::run` (`apps/supervisor/src/lib.rs:240`) — **only** supervises the host process |

### 1.2 Dependency closure at HEAD (evidence: `cargo tree`, `--locked --offline`)

`cargo tree -p wind-host -e normal` unique `wind-*` crates:

```text
wind-adapters wind-agent wind-capture wind-code-intelligence wind-context
wind-evaluation wind-evolution wind-host wind-integration-meshy wind-integration-sdk
wind-kernel wind-memory wind-model wind-platform wind-protocol wind-router
wind-runtime wind-security wind-session wind-skills wind-tooling wind-workspace
```

`cargo tree -p wind-cli -e normal` is identical minus `wind-host`.

`cargo tree -p wind-runtime -e dev` (test profile only) additionally contains:
`wind-integration-{blender,browser,desktop,host,mcp,research,unity,unreal,vscode}` and `wind-supervisor`.

Conclusions that drive every verdict below:

1. `browser`, `desktop` (UIA), `vscode`, `mcp`, `research`, `unity`, `unreal`, `blender` integration crates are **not compiled into any shipped binary** — they are `[dev-dependencies]` of `wind-runtime` only (`runtime/wind-runtime/Cargo.toml:36-51`). They cannot be reached by `wind-host` at all.
2. `wind-integration-host` (the execution gate/plugin host) is also dev-only (`Cargo.toml:40`); the production tool path is `wind-adapters::tools::ToolPipeline`, a different pipeline (`runtime/wind-runtime/src/composition/tooling.rs:313-333`).
3. `capture`, `meshy`, `sdk`, `memory`, `skills`, `evolution`, `evaluation` **are** normal dependencies and therefore linked, but no shipped call site exists for memory/skills/evolution/evaluation; capture is called only by the `course` module, which itself has no shipped entrypoint; meshy's `wind_adapters::meshy` transport is exported (`adapters/wind-adapters/src/lib.rs:13`) but called only from test targets and the dev-only unity/unreal crates.
4. `wind-supervisor` is dev-only for the runtime; the supervisor binary itself is a production owner of host process lifecycle but does not expose its release/bundle library through the CLI (`apps/supervisor/src/args.rs:46-105` parses flags only, no subcommands).

### 1.3 Production control surface (what the host can actually be asked to do)

- Commands: `protocol/wind-protocol/src/command.rs:13-110` — 12 kinds (`session.*`, `turn.submit`, `turn.cancel`, `task.retry`, `approval.decide`); `turn.submit` carries optional `control_execution` (`command.rs:115`).
- Control methods: `protocol/wind-protocol/src/control.rs:40-121` — 16 methods (`health`, `task_create`, `task_execute`, `execution_get`, `task_get/list/start/pause/resume/complete/cancel/snapshot/subscribe`, `settings_get`, `grants_get`, `emergency_stop`).
- Dispatch: `runtime/wind-runtime/src/control/handler.rs:175-193`; durable acceptance `:296-342`; worker `:699-779`; durable idempotency (payload digest + conflict) `:111-156`; emergency stop `:550-573`.
- Anything not in these two lists is not reachable from `wind-host`, regardless of library availability.

---

## 2. Capability matrix

### 2.1 Catalog capabilities and core runtime (C01–C24)

---

#### C01 — `kernel` (catalog `kernel`)
1. **Purpose**: minimal primitives (IDs, errors, clock, cancellation) used by every crate.
2. **Entrypoint**: linked into every binary; used on every command path (e.g. `runtime/wind-runtime/src/composition/core_modules.rs:66` id minting, `:92-101` execution).
3. **Adapter/integration**: `kernel/wind-kernel`.
4. **Persistence**: none.
5. **Tests**: `kernel/wind-kernel/tests/domain_contract.rs`, `kernel_purity.rs` — `CONTRACT`.
6. **Evidence**: `artifacts/evidence/target-v1/WA00/20260917T144919Z-8bf74d5/{manifest.json,logs/cargo-metadata-nodeps.json}`.
7. **Missing/gap**: none for reachability; no user-facing surface by design.
8. **Verdict**: `PRODUCTION_REACHABLE` — called by every production command.

---

#### C02 — `protocol` (catalog `protocol`)
1. **Purpose**: wire envelopes and versioned schemas (command/event/control).
2. **Entrypoint**: `core_modules.rs:60-89` (`build_command`), `:92-101` (`execute`); control validation `control/handler.rs:591-596`.
3. **Adapter/integration**: `protocol/wind-protocol`.
4. **Persistence**: none (schemas generated to `schemas/`).
5. **Tests**: `protocol/wind-protocol/tests/contracts.rs`, `dependency_rules.rs`, `schema_drift.rs` — `CONTRACT`; schema generation `apps/cli/src/commands/schema.rs` — `PROCESS` via CLI tests.
6. **Evidence**: `docs/architecture/protocol-v1.md`; WA00 manifest.
7. **Missing/gap**: none blocking.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C03 — `platform` (catalog `platform`)
1. **Purpose**: storage ownership/migrations, Windows process mechanics, observability, named-pipe IPC.
2. **Entrypoint**: storage open `runtime/wind-runtime/src/composition/repositories.rs` → `runtime_builder.rs:139`; migrations embedded `platform/wind-platform/src/database/migration.rs:24-55`; pipe `apps/host/src/lib.rs:108-111`; process sandbox `composition/tooling.rs:286-295`.
3. **Adapter/integration**: `platform/wind-platform`.
4. **Persistence**: `schema_versions` + all tables (see `migrations/sqlite/0001…0007`); WAL writer lock.
5. **Tests**: `platform/wind-platform/tests/migrations.rs`, `transactions.rs` (`CONTRACT`); `ipc_pipe.rs` (**NATIVE**, real named pipe + DACL); `handle_relative.rs`, `config_contract.rs`, `log_contract.rs` (`CONTRACT`).
6. **Evidence**: `evidence/g00/{storage,windows,ipc}/README.md`; `artifacts/evidence/target-v1/WA00/.../logs/migration-tables.txt`, `table-writers.txt`.
7. **Missing/gap**: none blocking; the process-sandbox native path is exercised only by `adapters/wind-adapters/tests/windows_sandbox.rs` (`NATIVE`).
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C04 — `workspace` (catalog `workspace`)
1. **Purpose**: resource identity, authority/protected paths, artifact lifecycle, leases.
2. **Entrypoint**: `runtime_builder.rs:143-148` (`WorkspaceService`); `core_modules.rs:123-148` (`ensure_workspace`, `resolve_workspace_context`); CLI `wind session`/`run` → `runtime.agents.*`.
3. **Adapter/integration**: `capabilities/workspace/wind-workspace` + `adapters/wind-adapters/src/persistence/workspace.rs`.
4. **Persistence**: `workspaces`, `principals`, `artifacts`, `artifact_orphans` (`0001`,`0002`), `resource_leases` (`0006`).
5. **Tests**: `capabilities/workspace/wind-workspace/tests/path_authority.rs` (`CONTRACT`); `adapters/wind-adapters/tests/workspace_registry.rs`, `artifacts.rs`, `storage_handle.rs` (`CONTRACT`); `runtime/wind-runtime/tests/durable_runtime.rs` (`PROCESS` for CLI paths, `CONTRACT` for facade); `apps/cli/tests/p33_windows_acceptance.rs::ac11_path_safety_sandbox` (`PROCESS`).
6. **Evidence**: `artifacts/evidence/g04/workspace/{path-authority,handle-toctou}.txt`.
7. **Missing/gap**: none blocking.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C05 — `security` / approval (catalog `security`)
1. **Purpose**: allow/ask/deny policy, approval lifecycle, sandbox preflight, grants.
2. **Entrypoint**: `composition/tooling.rs:283-301` (`PolicyEngine`, `SandboxService`, `ApprovalService`); pipeline `:313-329`; CLI `apps/cli/src/lib.rs:638-651` (`wind approvals`, `wind approve`) → `commands/tooling.rs:243,286`; control `grants_get`/`emergency_stop` `control/handler.rs:527,550`.
3. **Adapter/integration**: `capabilities/security/wind-security`; persistence `adapters/wind-adapters/src/persistence/security/approval.rs`.
4. **Persistence**: `approval_requests`, `approval_decisions` (`0004`); `resource_grants` (`0006`).
5. **Tests**: `capabilities/security/wind-security/tests/{policy,sandbox_preflight,credential_masking}.rs` (`CONTRACT`); `adapters/wind-adapters/tests/{approval_flow,windows_sandbox}.rs` (`CONTRACT`/`NATIVE`); `runtime/wind-runtime/tests/g04_e2e.rs`, `apps/cli/tests/p33_windows_acceptance.rs::ac07_approval_enforcement` (`PROCESS`).
6. **Evidence**: `artifacts/evidence/g04/{approval,policy,sandbox,appcontainer-confinement}.txt`; `artifacts/evidence/target-v1/WA00/...` (grants).
7. **Missing/gap**: grants are only enforced where the tool pipeline consults them; the integration gate's grant vocabulary (`wind-security::grants`) has no production dispatch path (see C24/I01).
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C06 — `execution` / tool runtime (catalog `execution`)
1. **Purpose**: tool descriptors, dispatch, durable attempt/effect ledger, verification runs.
2. **Entrypoint**: `composition/tooling.rs:257-399` (`Tooling::build`); registry `adapters/wind-adapters/src/tools/concrete/mod.rs:29-59` (28 builtin tools; `registry.rs:207`); agent loop `tooling.rs:354-389`.
3. **Adapter/integration**: `capabilities/execution/wind-tooling` + `adapters/wind-adapters/src/tools/**`.
4. **Persistence**: `tool_operations`, `tool_attempts`, `tool_results`, `process_registry`, `file_checkpoints`, `verification_runs` (`0004`).
5. **Tests**: `adapters/wind-adapters/tests/{tool_pipeline,tool_ledger,verification,p20_symbol_tools,p20_verification_targets,p21_acceptance,p21_mutation_gate}.rs` (`CONTRACT`); `capabilities/execution/wind-tooling/tests/intent_reconciliation_tests.rs` (`CONTRACT`); `runtime/wind-runtime/tests/{g04_e2e,g04_stabilization,p20_verification_auto,p21_closed_loop}.rs` (`CONTRACT`/`PROCESS`); `apps/cli/tests/p33_windows_acceptance.rs::ac06` (`PROCESS`).
6. **Evidence**: `artifacts/evidence/g04/{filesystem,process,verification,contracts/storage-ledger}.txt`.
7. **Missing/gap**: no integration/adapter tool is registered in the production registry (only file/git/symbol/process/verify tools); real external-app effects therefore have no production dispatch (FND-01 class).
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C07 — `adapters` (catalog `adapters`, legacy)
1. **Purpose**: legacy god-package holding persistence/providers/tools/secrets/artifacts for every capability (catalog marks `legacy: true`, `split_deadline: WA03`).
2. **Entrypoint**: everything; e.g. `runtime_builder.rs:32` (`SqliteSessionStore`, `SqliteWorkspaceStore`), `:163` (`ArtifactStore`), `providers.rs:18-21` (`OpenRouterAdapter`, `ScriptedAdapter`).
3. **Adapter/integration**: `adapters/wind-adapters`.
4. **Persistence**: all main-DB repositories; `provider_health.db`.
5. **Tests**: 29 targets under `adapters/wind-adapters/tests/` — mostly `CONTRACT`, `windows_sandbox.rs` is `NATIVE`, `provider_fault_matrix.rs`/`scripted_matrix.rs` use `wind-fixtures` (`CONTRACT`).
6. **Evidence**: `product-audit-eea879a-20260920/RUNTIME_WIRING.md:188-190` (legacy note); `adapters/wind-adapters/README.md`.
7. **Missing/gap**: split deadline (`WA03`) has passed but the crate still owns every capability's persistence/provider/tool mechanics; `adapters/wind-adapters/src/meshy` is a production-linked module with no production caller (see I10 Meshy).
8. **Verdict**: `PRODUCTION_REACHABLE` (by definition; the architectural debt is tracked, not a reachability gap).

---

#### C08 — `agent` lifecycle: session/turn/task (catalog `agent`)
1. **Purpose**: durable session lifecycle, turns/messages, task/agent records, recovery.
2. **Entrypoint**: `runtime_builder.rs:149-162` (`SessionService`, `SnapshotService`); `composition/session_commands.rs`; `composition/chat_commands.rs` (`TurnSubmit`); facades `runtime/wind-runtime/src/facade/{sessions,agents}.rs`; CLI `apps/cli/src/commands/session.rs`; control `task_*` `control/handler.rs:215-448`.
3. **Adapter/integration**: `capabilities/agent/session/wind-session` + `capabilities/agent/wind-agent`.
4. **Persistence**: `sessions`, `turns`, `turn_messages`, `events`, `command_idempotency`, `snapshots`, `tasks`, `task_attempts`, `agents`, `agent_runs` (`0001`–`0003`), delegation tables (`0006`).
5. **Tests**: `runtime/wind-runtime/tests/{durable_runtime,control_plane}.rs` (`CONTRACT`); `apps/host/tests/control_e2e.rs` (`PROCESS`); `apps/cli/tests/{session_cli,g04_cli,p29_session_recovery_ux}.rs` (`PROCESS`); `capabilities/agent/wind-agent/tests/{turn_state_machine,completion}.rs` (`CONTRACT`).
6. **Evidence**: `evidence/g02/{demo.json,run.json,test-run.txt}`; `docs/development/phase-01/g02/g02-test-report.md`.
7. **Missing/gap**: `#task.retry` is a protocol command but has no control method (control surface lists no retry), so retry is CLI/library-only.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C09 — Agent loop / coding (product area; catalog `agent`)
1. **Purpose**: goal → model → tool → verified change, with approvals, budget and verification.
2. **Entrypoint**: CLI `apps/cli/src/commands/chat.rs:449` (`run`) → `:483` (`runtime.agents.coding_task`) and `commands/tooling.rs:315` (`task`) → `:393`; host/control `control/handler.rs:274` (`task_execute`) → `:296` (`submit_coding`) → `facade/agents.rs:272` (`accept_coding_execution`) → worker `handler.rs:699` → `facade/agents.rs:397` (`run_accepted_coding`); resume after approval `facade/agents.rs:575`.
3. **Adapter/integration**: `capabilities/agent/wind-agent` `CodingLoop` wired at `composition/tooling.rs:354-389`; model port `composition/providers.rs:332-345`.
4. **Persistence**: `turns`, `turn_messages`, `model_requests`, `tool_operations/attempts/results`, `verification_runs`, `control_executions` (`0007`).
5. **Tests**: `tests/system/wp03_goal_deliverable.rs` — `test_ac01_typed_goal_submission_executes_coding_task` (`CONTRACT` over `RuntimeControl`), `test_ac03_multi_client_concurrent_health_and_cancel` / `fx01_process_path_executes_and_recovers_verified_delivery` (`PROCESS`, spawns `wind-host`), `fx01_live_host_model_edits_workspace_and_passes_verifier` (`LIVE`, `#[ignore]`, requires `OPENROUTER_API_KEY`; file `:922`); `apps/cli/tests/g03_cli.rs`, `apps/cli/tests/p27_coding_ux.rs`, `apps/cli/tests/p33_windows_acceptance.rs::ac06_coding_task_loop` (`PROCESS`); `apps/cli/tests/g03_live_smoke.rs` (`LIVE`, `#[ignore]`, `:127`); `runtime/wind-runtime/tests/{g03_chat,p15_optimization,p20_verification_auto,p21_closed_loop}.rs` (`CONTRACT`).
6. **Evidence**: `docs/reports/FX01_Completion_Report.md` (OFFLINE_PROCESS_E2E PASS; CRASH_RECOVERY PARTIAL); `evidence/g03/{demo.json,live-smoke.txt,test-run.txt}`; `artifacts/feature-validation/run_20260918_v1/` (168 cases, 159 PASS / 9 BLOCKED, commit `219a365`).
7. **Missing/gap**: crash windows after dispatch/before result and verifier-before-terminal are not forced (`FX01` report); live provider proof is a manual `#[ignore]` run, not an automated gate.
8. **Verdict**: `PRODUCTION_REACHABLE` (scripted-model process path is durable and tested; live-provider claim rests on opt-in evidence).

---

#### C10 — Control plane / durable execution (product area; catalog `host` + `runtime`)
1. **Purpose**: named-pipe control plane, durable acceptance/queue/worker/lease, idempotency, snapshot/tail, emergency stop.
2. **Entrypoint**: `apps/host/src/lib.rs:89-165`; service `control/handler.rs:62-89` (queued recovery at `:80`), dispatch `:175`, worker fencing `:699-779`; server `control/server.rs`; transport `platform/wind-platform/src/ipc`.
3. **Adapter/integration**: `runtime/wind-runtime/src/control/**`; wire contract `protocol/wind-protocol/src/control.rs`.
4. **Persistence**: `control_executions` (`migrations/sqlite/0007_control_execution.sql`) + `command_idempotency` + `.wind/control/idempotency.json` (`control/handler.rs:854-883`); per-operation lease columns in `0007`.
5. **Tests**: `apps/host/tests/control_e2e.rs::{ui_crash_does_not_end_the_task_and_reopen_sees_the_same_outcome,host_restart_keeps_the_task_and_changes_the_generation}` (`PROCESS`); `runtime/wind-runtime/tests/control_plane.rs` 11 tests (`CONTRACT`; transport-free); `tests/system/wp03_goal_deliverable.rs::{test_ac03_multi_client_concurrent_health_and_cancel,fx01_concurrent_acceptance_is_single_and_terminal_write_is_fenced,fx01_restart_with_running_execution_quarantines_as_needs_reconciliation}` (`PROCESS`/`CONTRACT`).
6. **Evidence**: `docs/reports/FX01_Completion_Report.md`; `artifacts/product-completion/P00/runner/a05-hung/{state.json,process-tree.txt}` + `outputs/a05-wait-output.json` (P00 runner deadline + process-tree cleanup demonstration).
7. **Missing/gap**: `NEEDS_RECONCILIATION` is fail-closed, not resumable; no automated crash-window matrix; idempotency JSON persistence is best-effort (write failure does not fail the operation, `handler.rs:153-155`).
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C11 — `host` binary (catalog `host`)
1. **Purpose**: single-writer durable runtime owner + control server.
2. **Entrypoint**: `apps/host/src/main.rs:15` → `apps/host/src/lib.rs:89`.
3. **Adapter/integration**: `apps/host` (deps: `wind-runtime`, `wind-platform` only — `apps/host/Cargo.toml:18-21`).
4. **Persistence**: opens the workspace runtime store once (writer lock).
5. **Tests**: `apps/host/tests/control_e2e.rs` (`PROCESS`); `tests/system/wp03_goal_deliverable.rs` (`PROCESS`); `apps/host` unit tests in `lib.rs`/`args.rs` (`CONTRACT`).
6. **Evidence**: `docs/reports/FX01_Completion_Report.md`; P00 runner logs.
7. **Missing/gap**: none for reachability.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C12 — `runtime` composition root (catalog `runtime`)
1. **Purpose**: wires every capability core once; facade-only public surface.
2. **Entrypoint**: `runtime/wind-runtime/src/composition/runtime_builder.rs:113-381` (`WindRuntime::open`); facades `facade/{agents,sessions,models,tools,artifacts}.rs`.
3. **Adapter/integration**: `runtime/wind-runtime`.
4. **Persistence**: none of its own (delegates).
5. **Tests**: `runtime/wind-runtime/tests/*` (15 targets) — `CONTRACT`/`PROCESS`; `runtime/wind-runtime/tests/dependency_rules.rs` (`CONTRACT`).
6. **Evidence**: `ARCHITECTURE.md:50-68`; `WIND_AGENT_RUNTIME.md`.
7. **Missing/gap**: `evolution`, `schedule`, `course` modules are public but unwired (see C15/C16/C17/I14/I15/I16); `start_scripted_router` (`composition/router_service.rs:42`) is exported for tests/demos and is not called by any shipped binary.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C13 — Router / model provider (catalog `router`; product area)
1. **Purpose**: model catalog, provider adapters, gateway retry/health/quota, standalone router service.
2. **Entrypoint**: in-process gateway `composition/providers.rs:150-400` (OpenRouter adapter `:186-192`, scripted `:193-204`, **Google rejected** `:205-211`); router mode `providers.rs:190-204` + `:332-340` (`RouterModelPort`, env `WIND_ROUTER_URL`/`WIND_ROUTER_ADDR`); router binary `services/router/wind-router/src/main.rs:46`; admin CLI `apps/cli/src/lib.rs:160-170` → `commands/router.rs:47`.
3. **Adapter/integration**: `services/router/wind-model`, `services/router/wind-router`, `adapters/wind-adapters/src/providers/**`.
4. **Persistence**: main DB `model_requests`, `model_usage`, `model_tool_calls` (`0003`); router DB `router_requests`, `router_attempts`, `router_events`, `router_ownership` (`services/router/wind-router/src/persistence/schema.rs:11-60`); `provider_health.db` (`providers.rs:300-314`).
5. **Tests**: `services/router/wind-model/tests/*` (8 targets, `CONTRACT`); `services/router/wind-router/tests/{router_binary_baseline,router_dispatch_wait,router_persistence_and_recovery,router_production_config,router_quota_pool,router_stream_timeouts,router_retention,router_contract}.rs` (`CONTRACT`/`PROCESS`); `router_phase7_multiprocess.rs` (`PROCESS`, spawns the real binary: `many_clients_share_one_router_process` `:251`, `router_restart_recovers_a_committed_in_flight_request` `:306`, `clients_survive_a_router_kill_and_restart` `:365`, `child_host_submits_and_stays_attached` `:452`, `host_death_while_router_completes_keeps_one_logical_request` `:473`); `router_live_smoke.rs` (`LIVE`, `#[ignore]` `:194`); `apps/cli/tests/router_cli_integration.rs` (`PROCESS`).
6. **Evidence**: `evidence/router-live-smoke/20260917T194159Z/report.json` (live OpenRouter via the router binary, 8/8 succeeded, binary sha256 recorded); `evidence/g03/live-smoke.txt` (CLI live smoke, cost recorded); `artifacts/evidence/target-v1/WA01/{...}`.
7. **Missing/gap**: Google wire path explicitly unimplemented (`providers.rs:205-211`); default cost policy is `FreeOnly` (`providers.rs:228`); provider identity/instance split is only partially covered (`tests/system/wp02_provider_cost.rs`); no automated live gate.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C14 — `intelligence` / context (catalog `intelligence`)
1. **Purpose**: code index (L1/L2), deterministic queries, context assembly/planner/pack, working set freshness.
2. **Entrypoint**: `runtime_builder.rs:208-256` (`WorkspaceIntelligence`, `IntelligencePlanner`); `composition/tooling.rs:330-332,365-375` (symbol tools, verification planner, mutation gate); `composition/providers.rs:386` (`ContextCorePort`).
3. **Adapter/integration**: `capabilities/intelligence/wind-code-intelligence`, `wind-context`, `adapters/wind-adapters/src/intelligence/**`.
4. **Persistence**: `working_sets` (`0005`); index store `.wind/intelligence/index.db` (`adapters/wind-adapters/src/intelligence/persistence/`).
5. **Tests**: `capabilities/intelligence/context/wind-context/tests/{context_assembly,context_pack,context_planner,evidence_foundation}.rs` (`CONTRACT`); `adapters/wind-adapters/tests/{code_index_incremental,code_index_python,code_index_rust,context_evidence,planner_routing}.rs` (`CONTRACT`); `runtime/wind-runtime/tests/{p19_context_pack,p20_verification_auto,p21_closed_loop}.rs` (`CONTRACT`); `apps/cli/tests/{p28_intelligence_hardening,p33_windows_acceptance::ac05}.rs` (`PROCESS`).
6. **Evidence**: `artifacts/evidence/target-v1/WA01/20260917T174947Z-86aff15` (context revalidation); `artifacts/evidence/target-v1/WA00/.../table-writers.txt`.
7. **Missing/gap**: index watcher/live refresh is not implemented (refresh only at startup when empty and on mutation inside the loop — `runtime_builder.rs:211-224`).
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### C15 — `memory` (catalog `memory`)
1. **Purpose**: run evidence collection, lessons, scoped retrieval, invalidation.
2. **Entrypoint**: **ABSENT** from the host/CLI call path. The only in-repo consumers are `runtime/wind-runtime/src/evolution/{memory,skills}.rs` (the unwired `evolution` module) and test targets.
3. **Adapter/integration**: `capabilities/memory/wind-memory` (pure domain library; no `rusqlite`/`Storage` usage in its `src/`).
4. **Persistence**: **none** — catalog declares `owned_tables: memory_entries, evidence_links` (`docs/architecture/capability-catalog.json:325-328`) but no migration creates them (`migrations/sqlite/` has 0001–0007 and none mentions either table).
5. **Tests**: in-crate unit tests (`capabilities/memory/wind-memory/src/**`) + `tests/system/memory_skills/gates.rs` (`CONTRACT`); `tests/system/wp12_evolution_memory.rs` (`CONTRACT`).
6. **Evidence**: `docs/development/target-v1/progress/WA08.md`; `product-audit-eea879a-20260920/CAPABILITY_MATRIX.csv:17` ("no production call site").
7. **Missing/gap**: no production call site, no SQLite persistence, no control method/CLI command. `wind-memory` **is** in the host dependency closure (normal dep `runtime/wind-runtime/Cargo.toml:17`) but nothing calls it.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### C16 — `skills` (catalog `skills`)
1. **Purpose**: skill manifest/resolution/registry/install/rollback/generation.
2. **Entrypoint**: **ABSENT** from host/CLI; consumers are `runtime/wind-runtime/src/evolution/skills.rs` and tests.
3. **Adapter/integration**: `capabilities/skills/wind-skills`; packages `skills/builtin/<id>/<version>/` (`SKILL.md`, `manifest.toml`, `provenance.json`, schemas).
4. **Persistence**: **none** — declared `skill_versions`, `skill_installations` (`capability-catalog.json:490-493`) have no migration.
5. **Tests**: in-crate unit tests + `tests/system/memory_skills/gates.rs` (`CONTRACT`), `tests/system/wp12_evolution_memory.rs` (`CONTRACT`).
6. **Evidence**: `docs/development/target-v1/progress/WA08.md`; audit CSV row 18.
7. **Missing/gap**: same as C15; the desktop `SkillsView` (`apps/desktop/src/features/skills/mod.rs`) is a view model with no control method behind it.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### C17 — `evolution` / beta (catalog `evolution`; product area)
1. **Purpose**: candidate bundles, experiments, beta activation, proposals, promotion boundaries.
2. **Entrypoint**: **ABSENT** from any shipped call path. `runtime/wind-runtime/src/evolution/**` is `pub` (`runtime/wind-runtime/src/lib.rs:27`) but referenced only by tests; `apps/supervisor` links `wind-evolution` (`apps/supervisor/Cargo.toml:19`) only inside `releases.rs` (`:9`), and the supervisor CLI has no release/promotion subcommands (`apps/supervisor/src/args.rs:46-105`). Desktop `BetaLabView` (`apps/desktop/src/features/beta_lab/mod.rs:80`) is a view model with no control method.
3. **Adapter/integration**: `capabilities/evolution/wind-evolution` + `runtime/wind-runtime/src/evolution/{grader,loop,memory,redaction,rollback,skills}.rs`.
4. **Persistence**: none (candidate/experiment state machines only; `capability-catalog.json:148`).
5. **Tests**: `tests/system/beta_isolation/gates.rs::{wa09_t01,wa09_t04,wa09_t06}` (`CONTRACT`); `tests/system/promotion/gates.rs::{wa09_t02,wa09_t03,wa09_t05}` (`CONTRACT`); `tests/system/wp12_evolution_memory.rs` (`CONTRACT`); `tests/system/wp01_foundation.rs::{test_beta_cannot_modify_stable_digest,test_candidate_cannot_increase_budget_or_self_promote}` (`CONTRACT`).
6. **Evidence**: `docs/development/target-v1/progress/WA09.md`, `WA10.md`; `artifacts/evidence/target-v1/WA10/20260918T120000Z-wa10/{manifest.json,summary.md}`.
7. **Missing/gap**: no production entrypoint (host/CLI/supervisor-CLI); the only "product" artifact is `SUPPORT_MATRIX.md:41` claiming `Evolution STABLE`.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### C18 — `evaluation` (catalog `evaluation`)
1. **Purpose**: independent evaluation runner, task splits/holdout, grading, regression.
2. **Entrypoint**: **ABSENT**; used by the unwired `runtime/wind-runtime/src/evolution/{grader,loop}.rs` and by `apps/supervisor/src/holdout.rs` (library, no CLI).
3. **Adapter/integration**: `evaluation/wind-evaluation`; release scenarios `evaluation/release/{scenarios.toml,support-matrix.toml}`.
4. **Persistence**: none.
5. **Tests**: `tests/system/{beta_isolation,promotion}/gates.rs` (`CONTRACT`); `tests/system/wp12_evolution_memory.rs` (`CONTRACT`); in-crate tests.
6. **Evidence**: `docs/development/target-v1/progress/WA10.md`; `evaluation/release/README.md`.
7. **Missing/gap**: same no-call-site gap as C17; `SUPPORT_MATRIX.md:33` holdout claim is backed by `wp14_release_v1` test code only.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### C19 — `supervisor` host lifecycle (catalog `supervisor`)
1. **Purpose**: start/monitor/restart the host with bounded backoff and ceiling.
2. **Entrypoint**: `apps/supervisor/src/main.rs:24` → `apps/supervisor/src/lib.rs:240` (`run`) → `supervise` (`:146`) → `ProcessLauncher` (`:187-236`, spawns sibling `wind-host.exe` per `apps/supervisor/src/args.rs:121-131`).
3. **Adapter/integration**: `apps/supervisor`.
4. **Persistence**: none.
5. **Tests**: in-crate unit tests `apps/supervisor/src/lib.rs:257-346` (`CONTRACT`); `tests/system/installation/gates.rs` uses `wind_supervisor` library (`CONTRACT`).
6. **Evidence**: `docs/development/target-v1/progress/WA10.md`; `artifacts/evidence/target-v1/WA10/...`.
7. **Missing/gap**: the shipped supervisor can only supervise; its `bundle`, `updates`, `promotion`, `rollback`, `recovery`, `runbook` modules (see C21) are unreachable from the CLI.
8. **Verdict**: `PRODUCTION_REACHABLE` (host lifecycle only).

---

#### C20 — Release packaging / install of `wind.exe` (product area)
1. **Purpose**: produce and install the CLI release artifact.
2. **Entrypoint**: `scripts/package.ps1` (copies `wind.exe`, zips, writes `SHA256SUMS`); `scripts/install.ps1` (installs `wind.exe` into `%LOCALAPPDATA%\WindAgent\bin`); `scripts/release-gate.ps1` orchestrates; artifact present at `dist/wind-windows-x64.zip` + `dist/wind.exe` + `dist/SHA256SUMS`.
3. **Adapter/integration**: `apps/cli`; release code in `apps/supervisor/src/bundle.rs` (library, see C21).
4. **Persistence**: `%LOCALAPPDATA%\WindAgent\{bin,config,data,logs,backups,recordings,projects}` layout.
5. **Tests**: `apps/cli/tests/p32_release_packaging.rs::{package_produces_release_artifacts,checksum_manifest_matches_artifacts,archive_unpacks_and_reports_release_version}` (`PROCESS`, drives PowerShell packaging); `apps/cli/tests/p33_windows_acceptance.rs::ac01_installation_smoke_and_version` (`PRODUCT`, runs `install.ps1` + installed binary).
6. **Evidence**: `dist/SHA256SUMS`; `docs/operations/mvp-acceptance.md`; `artifacts/evidence/target-v1/WA10/...`.
7. **Missing/gap**: the package contains **only `wind.exe`** — `wind-host.exe`, `wind-desktop.exe`, `wind-router.exe`, `wind-supervisor.exe` are not packaged, contradicting `SUPPORT_MATRIX.md:48-49`. No Authenticode signature by policy (`SUPPORT_MATRIX.md:6-8`).
8. **Verdict**: `PRODUCTION_REACHABLE` (for the CLI-only artifact; the 4-executable claim is a gap, not a reachability fact).

---

#### C21 — User-scope bundle / upgrade / rollback / promotion (supervisor library)
1. **Purpose**: install bundle, dependency detection, signed-release manifest, upgrade/rollback, promotion authority, runbook.
2. **Entrypoint**: **ABSENT** from CLI/binary. All of `apps/supervisor/src/{bundle,updates,promotion,rollback,recovery,runbook,bootstrap,health,holdout,releases}.rs` is library; `args.rs` exposes no subcommand; `main.rs` only supervises.
3. **Adapter/integration**: `apps/supervisor` + `evaluation/wind-evaluation/src/release`.
4. **Persistence**: `config/private-release-manifest.json`, `data/schema.json` (referenced by `bundle.rs:39-40,167`).
5. **Tests**: `tests/system/wp14_release_v1.rs::{test_dependency_detection_and_user_scope_bundle_integrity,test_clean_install_and_uninstall_data_retention_policy,test_upgrade_with_backup_and_automatic_rollback_on_health_failure,test_operational_diagnostics_and_secret_redacted_export}` (`CONTRACT`); `tests/system/{installation,upgrade,restore,soak}/gates.rs` (`CONTRACT`).
6. **Evidence**: `artifacts/evidence/target-v1/WA10/20260918T120000Z-wa10/summary.md`; `docs/operations/target-v1/{installation,upgrade-rollback,backup-restore,recovery-runbook}.md`.
7. **Missing/gap**: no binary/CLI exposes install/upgrade/promotion/rollback; `SUPPORT_MATRIX.md:42` "Installer / upgrade STABLE" is a library+test claim. `scripts/install.ps1` is the only shipped installer and it installs only `wind.exe`.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### C22 — `desktop` shell (catalog `desktop`)
1. **Purpose**: desktop control-plane client shell (contract shell, no UI renderer).
2. **Entrypoint**: `apps/desktop/src/main.rs:76` → `--probe` (`:91`, dependency probe) / default (`:110`, `DesktopShell::health`, optional `--list`).
3. **Adapter/integration**: `apps/desktop` (dependency: `wind-runtime` only, `apps/desktop/Cargo.toml:18-22`); shared control client `runtime/wind-runtime/src/control/client.rs`.
4. **Persistence**: none.
5. **Tests**: `tests/system/wp04_desktop_app.rs` (6 tests, `CONTRACT` over real runtime + loopback control server); in-crate tests in `apps/desktop/src/**`.
6. **Evidence**: `docs/development/target-v1/WA03-desktop-host.md`; `product-audit-eea879a-20260920/RUNTIME_WIRING.md:19` ("contract shell", no Tauri/renderer).
7. **Missing/gap**: no GUI; no mission create / goal execution from the desktop binary; the binary cannot render integrations, memory, skills or beta-lab views.
8. **Verdict**: `PRODUCTION_REACHABLE` (control shell only).

---

#### C23 — Desktop feature views (memory / skills / beta lab / recording / integrations)
1. **Purpose**: typed view models for the desktop renderer.
2. **Entrypoint**: **ABSENT** — `apps/desktop/src/features/{memory,skills,beta_lab,recording}/mod.rs` and `apps/desktop/src/integrations.rs` are library modules; `apps/desktop/src/lib.rs:33` re-exports them, but `main.rs` never constructs them.
3. **Adapter/integration**: `apps/desktop`.
4. **Persistence**: none.
5. **Tests**: in-crate tests in those modules; `tests/system/wp04_desktop_app.rs` exercises missions/runs/controls, not these views.
6. **Evidence**: `docs/development/target-v1/WA05-integration-sdk.md` (integrations view).
7. **Missing/gap**: no control methods feed these views (memory/skills/beta/recording have no host API — C15/C16/C17/I16).
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### C24 — `integrations` SDK / gate / plugin host (catalog `integrations`)
1. **Purpose**: one execution gate for app tools/MCP/scripts/skills, plugin lifecycle and process isolation.
2. **Entrypoint**: **ABSENT**. `wind-integration-host` is a dev-dependency (`runtime/wind-runtime/Cargo.toml:40`); the production tool path is `ToolPipeline` (C06), which knows nothing about `ExecutionGate`, `PluginRegistry` or `IntegrationHost`.
3. **Adapter/integration**: `integrations/wind-integration-sdk`, `integrations/wind-integration-host` (real gate + real `PluginProcessLauncher` at `integrations/wind-integration-host/src/launcher.rs:158`; `ensure_running_process` at `src/plugin.rs:298-330`). Note the legacy `ensure_running` (`plugin.rs:240-250`) still only flips state, and no production code calls either.
4. **Persistence**: none (`GateStore` is a port; catalog says "SQL binding is composition-root work", `ARCHITECTURE.md:186`).
5. **Tests**: `integrations/wind-integration-sdk/tests/rpc_tests.rs` (`CONTRACT`); `integrations/wind-integration-host/tests/host_tests.rs` (`CONTRACT`); `tests/system/integration_gate/{gate,browser,desktop,mcp,conformance}.rs` (`CONTRACT` with in-process script adapters); `tests/system/wp03_goal_deliverable.rs::test_ac07_plugin_launcher_spawn_and_hash_verification` (`PROCESS`, spawns `cmd.exe` keep-alive child and proves hash/handshake/crash isolation).
6. **Evidence**: `docs/development/target-v1/WA05-integration-sdk.md`, `progress/WA05.md`; `integrations/README.md`.
7. **Missing/gap**: the real gate and the real process launcher exist and are E2E-tested, but **no shipped binary links them**; no plugin binary is shipped; no persisted gate store.
8. **Verdict**: `DEV_OR_TEST_ONLY` (real library, test-only reachability).

---

### 2.2 Integration and product-area capabilities (I01–I18)

---

#### I01 — Browser automation
1. **Purpose**: observe/interact/submit/download on a browser with reconcile and secret redaction.
2. **Entrypoint**: **ABSENT** from shipped binaries. `BrowserAdapter`/`FixtureBrowser` are used only by tests.
3. **Adapter/integration**: `integrations/wind-integration-browser`. `integration.toml:5-11` declares `[[application]] name="chromium" backend="fixture"` and "a CDP/Playwright adapter is a follow-up". Port is real (`src/backend.rs:107-126`, `InteractAction::Type(String)` at `:34-38` — the FND-07 no-text gap is fixed), but the only implementation is `FixtureBrowser` (`src/fixture.rs:53`).
4. **Persistence**: none.
5. **Tests**: `integrations/wind-integration-browser/tests/browser_actions_tests.rs` (`CONTRACT`); `tests/system/integration_gate/browser.rs::{wa05_t03_a_lost_submit_response_is_reconciled_without_a_duplicate,wa05_t05_page_instructions_do_not_open_rights_or_leak_secrets}` (`CONTRACT`); `tests/system/wp05_native_bridges.rs::{test_browser_type_with_text_content_and_download_receipt,test_observation_redacts_secrets}` (`CONTRACT`).
6. **Evidence**: `product-audit-eea879a-20260920/RUNTIME_WIRING.md:103-119` (contract-only at baseline); `docs/development/target-v1/WA05-integration-sdk.md`.
7. **Missing/gap**: no CDP/Playwright/Edge driver, no real download/effect path, no production registration, `SUPPORT_MATRIX.md:35` (`Edge STABLE`) is not backed by a browser backend.
8. **Verdict**: `FIXTURE_ONLY`.

---

#### I02 — Edge backend / persistent profile
1. **Purpose**: one persistent Edge profile owner, login lifetime, single-owner lock.
2. **Entrypoint**: **ABSENT** from shipped binaries and from the fixture-only browser backend.
3. **Adapter/integration**: `integrations/wind-integration-browser/src/profile.rs:61-144` (`EdgeProfile::open/login/needs_login`) — real filesystem lock/profile bookkeeping, **no Edge process, no CDP, no cookie extraction**.
4. **Persistence**: profile directory on disk (per-channel roots from `wind_platform::isolation::ChannelLayout`).
5. **Tests**: `tests/system/wp05_native_bridges.rs::test_ac10_edge_persistent_profile_single_owner` (`CONTRACT`/`NATIVE` FS, no browser).
6. **Evidence**: same as I01.
7. **Missing/gap**: no real Edge instance is ever launched; login state is a synthetic file (`profile.login(Some(ts))`).
8. **Verdict**: `FIXTURE_ONLY`.

---

#### I03 — Desktop / UI Automation bridge
1. **Purpose**: accessibility-first observation, guarded coordinate fallback, interaction lease.
2. **Entrypoint**: **ABSENT**. `integration.toml:5-11` declares `backend = "fixture"`; the only `DesktopBridge` impl is `FixtureDesktopBridge` (`src/fixture.rs:234`).
3. **Adapter/integration**: `integrations/wind-integration-desktop` (`src/bridge.rs:151-162` defines `observe/set_text/click_coordinates`; no UIA COM code exists — repo-wide search for `uiautomation|IUIAutomation|CoCreateInstance` finds nothing outside docs).
4. **Persistence**: none.
5. **Tests**: `integrations/wind-integration-desktop/tests/lease_tests.rs` (`CONTRACT`); `tests/system/integration_gate/desktop.rs::{wa05_t04,wa05_t06}` (`CONTRACT`); `tests/system/wp05_native_bridges.rs::test_ac09_stale_window_target_rejected` (`CONTRACT`).
6. **Evidence**: `RUNTIME_WIRING.md:121-123`; `docs/development/target-v1/WA05-integration-sdk.md`.
7. **Missing/gap**: no UIA backend; `SUPPORT_MATRIX.md:34` claims VS Code `STABLE` and the WP05 name "native bridges" overstates the fixture bridge.
8. **Verdict**: `FIXTURE_ONLY`.

---

#### I04 — VS Code bridge / presentation
1. **Purpose**: revision-guarded edits/saves, command allowlist, course presentation worktree.
2. **Entrypoint**: **ABSENT**; `integration.toml:5-11` declares `backend = "fixture"` and "the real extension handshake is a follow-up"; no extension package exists (no `package.json` anywhere in the repo).
3. **Adapter/integration**: `integrations/wind-integration-vscode` (`src/bridge.rs:198-218`; `BufferConflict` `:101`; fixture `src/fixture.rs:110`; presentation worktree `src/presentation.rs`, tested in `tests/presentation_tests.rs`).
4. **Persistence**: presentation worktrees are real files on disk.
5. **Tests**: `integrations/wind-integration-vscode/tests/presentation_tests.rs` (`CONTRACT`); `tests/system/wp05_native_bridges.rs::test_ac08_vscode_buffer_conflict_when_user_edits` (`CONTRACT`); `tests/system/wp07_course_pilot.rs::test_record_with_chapter_markers_and_vscode_actions` uses `FixtureVscodeBridge` (`CONTRACT`).
6. **Evidence**: `docs/development/target-v1/WA05-integration-sdk.md`; `SUPPORT_MATRIX.md:34`.
7. **Missing/gap**: no VS Code extension, no IPC/handshake to a real editor.
8. **Verdict**: `FIXTURE_ONLY`.

---

#### I05 — MCP
1. **Purpose**: MCP tool discovery/dispatch with deployment-assigned effect classes.
2. **Entrypoint**: **ABSENT**; `integration.toml:5-8` declares `backend = "fixture"`.
3. **Adapter/integration**: `integrations/wind-integration-mcp` (`src/lib.rs:1-9`; `src/fixture.rs` implements `McpServer`; `protocol.rs` defines the manifest/schema types).
4. **Persistence**: none.
5. **Tests**: `tests/system/integration_gate/mcp.rs::wa05_t01_an_mcp_write_without_a_grant_is_denied` (`CONTRACT`).
6. **Evidence**: `RUNTIME_WIRING.md:154` (fixture at baseline); `docs/development/target-v1/WA05-integration-sdk.md`.
7. **Missing/gap**: no stdio/SSE MCP transport, no MCP server process management (the plugin launcher is not wired — C24).
8. **Verdict**: `FIXTURE_ONLY`.

---

#### I06 — Research
1. **Purpose**: source normalization, claim/calculation checking, provenance-tracked report.
2. **Entrypoint**: **ABSENT**; only fixtures and the SDK adapter.
3. **Adapter/integration**: `integrations/wind-integration-research` (`src/{adapter,source,claim,calculation,report,fixture}.rs`; `fixture.rs:14-27` supplies `https://example.test/*` sources).
4. **Persistence**: none.
5. **Tests**: `tests/system/engine_recovery/gates.rs::{wa07_t04_the_research_verifier_catches_unit_time_and_source_conflicts,wa07_t06_a_trading_action_is_denied_while_research_still_completes}` (`CONTRACT`).
6. **Evidence**: `integrations/wind-integration-research/compatibility.md`; `RUNTIME_WIRING.md:137`.
7. **Missing/gap**: no live research backend/fetch; no production registration.
8. **Verdict**: `FIXTURE_ONLY`.

---

#### I07 — Blender
1. **Purpose**: version-locked headless `bpy` import/normalize/save/reopen/export with scene validation.
2. **Entrypoint**: **ABSENT** from shipped binaries. Real code exists: discovery (`src/discovery.rs:199-215` spawns `blender --version`), scripting (`src/scripting.rs:191` spawns headless Blender with timeout/cancel), scene validation, manifest hashing, effect matrix.
3. **Adapter/integration**: `integrations/wind-integration-blender`; SDK tool wrapper `src/tool.rs`.
4. **Persistence**: `.blend`/GLB/FBX/manifest files under a test/workspace dir; no DB.
5. **Tests**: `tests/system/wp10_blender_interchange.rs` — `test_blender_version_discovery_and_headless_probe` (`LIVE` when a 4.5.x install is discovered, else contract with `[WP10][BLOCKED_EXTERNAL]`), `test_ac20_import_asset_save_reopen_and_scene_inspection` (`LIVE`/fixture fallback `:154-166`), `test_ac20_export_interchange_formats_glb_fbx_with_texture_integrity`, `test_ac20_missing_texture_or_unsupported_effect_flags_explicit_error` (`CONTRACT`), `test_blender_operation_concurrency_lock_and_cancellation`.
6. **Evidence**: `integrations/wind-integration-blender/README.md`, `ARCHITECTURE.md`; `product-audit-eea879a-20260920/CAPABILITY_MATRIX.csv:27` ("not_found_in_search_scope" at baseline, now implemented).
7. **Missing/gap**: not linked into any shipped binary; `SUPPORT_MATRIX.md:38` (`Blender STABLE`) rests on conditional tests only.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I08 — Unreal
1. **Purpose**: engine discovery/version lock, headless commandlet, Level Sequence/shot manifests, frame-range crash resume, master export.
2. **Entrypoint**: **ABSENT**. Real code exists: `src/discovery.rs:287` (`discover`), `:431-458` (`ProcessHeadlessRunner` spawns `UnrealEditor-Cmd.exe`), `src/timeline.rs:266-441` (FFmpeg master encode/concat/decode oracle).
3. **Adapter/integration**: `integrations/wind-integration-unreal`; depends on `wind-integration-blender` and `wind-integration-meshy` for ingest (`Cargo.toml:13-14`).
4. **Persistence**: frame manifests/checkpoints and exported media on disk; no DB.
5. **Tests**: `tests/system/wp11_unreal_cinematic.rs` — discovery `LIVE`-conditional (`:70-92`), `test_asset_ingest_from_blender_manifest` (`CONTRACT`), `test_level_sequence_revision_and_shot_definitions` (`CONTRACT`), `test_ac21_crash_render_resumes_missing_frame_range_without_recreating_assets` (`CONTRACT` with `FixtureFrameRenderer`), `test_ac21_per_shot_dirty_rebuild_and_master_export` (`LIVE` FFmpeg if installed; frames are `FixtureFrameRenderer`).
6. **Evidence**: `integrations/wind-integration-unreal/compatibility.md`; `tests/system/engine_recovery/gates.rs::wa07_t02`.
7. **Missing/gap**: no Unreal project/editor plugin ships; no production registration; the "cinematic" master is FFmpeg-composited synthetic frames, not MRQ output.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I09 — Unity
1. **Purpose**: Hub/editor discovery, batchmode runs, scene inspection/property mutation, domain-reload recovery, asset ingest.
2. **Entrypoint**: **ABSENT**. Real code exists: `src/discovery.rs:169` and `:597` spawn the editor via `Command::new`.
3. **Adapter/integration**: `integrations/wind-integration-unity`; depends on blender+meshy for ingest (`Cargo.toml:13-14`).
4. **Persistence**: Unity project/`Assets`/`.meta` files on disk; no DB.
5. **Tests**: `tests/system/wp13_unity_slice.rs` — `test_unity_hub_and_editor_discovery_probe` (`CONTRACT` with `UnityInstall::mock*`; live path conditional on an Editor), `test_asset_import_from_blender_meshy_with_meta_preservation` (`CONTRACT`), `test_scene_inspection_property_mutation_and_checkpoint`, `test_domain_reload_recovery_via_operation_id` (fixture bridge), `test_negative_outcomes_compile_error_and_test_failure`; `tests/system/engine_recovery/gates.rs::wa07_t01` (`CONTRACT`).
6. **Evidence**: `integrations/wind-integration-unity/compatibility.md`; `SUPPORT_MATRIX.md:40` (`Unity PARTIAL`, live batchmode blocked).
7. **Missing/gap**: no C# editor extension, no proven live `-batchmode` run.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I10 — Meshy
1. **Purpose**: paid asset generation lifecycle: submit/poll/download, cache, budget, paid-task dedupe.
2. **Entrypoint**: **ABSENT** from the host/CLI. A real transport exists and is linked into production by accident of crate ownership: `adapters/wind-adapters/src/meshy/transport.rs` (`ReqwestMeshyTransport`, `ReqwestAssetFetcher`), exported at `adapters/wind-adapters/src/lib.rs:13` and pulled in by `adapters/wind-adapters/Cargo.toml:22`. No production code calls it; consumers are `wind-integration-{unity,unreal}/src/ingest.rs` (dev-only) and tests.
3. **Adapter/integration**: `integrations/wind-integration-meshy` (orchestrator/task store/budget) + `wind-adapters::meshy`.
4. **Persistence**: `FileTaskStore` JSON (in tests, `wp09:58,113`) plus downloaded assets on disk; no DB.
5. **Tests**: `tests/system/wp09_meshy_asset.rs` (5 tests, all `CONTRACT` with `FixtureTransport`/`FixtureFetcher`); the file header states verbatim: "All scenarios use deterministic fixtures: 100% pass with no Meshy credit or network. Live acceptance with a real key remains `BLOCKED_EXTERNAL`" (`wp09:17-18`).
6. **Evidence**: `integrations/wind-integration-meshy/ARCHITECTURE.md`; `docs/development` (WP09).
7. **Missing/gap**: no production call site, no live acceptance, no API-key path in host/CLI.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I11 — Capture / recording
1. **Purpose**: recording sessions, segments, disk reserve, recovery, master export.
2. **Entrypoint**: **ABSENT** from host/CLI. `wind-capture` is linked (normal dep `runtime/wind-runtime/Cargo.toml:27`) and called only by `runtime/wind-runtime/src/course/{pipeline,schema}.rs` (unwired, I14). CLI has no capture/recording command.
3. **Adapter/integration**: `integrations/capture`; the "native" recorder is an **FFmpeg-driven synthetic clip encoder**: `NativeRecorder` (`src/native/mod.rs:21-111`) calls `FFmpegTool::encode_motion_clip` which sources `testsrc2=...` + `sine=...` (`src/media/mod.rs:120-193`, source filter at `:137`). Encoder preference `h264_nvenc` else `libx264` (`media/mod.rs:108-116`), output verified by external `ffprobe`/`ffmpeg -f null -`.
4. **Persistence**: `DiskSegmentStore` `.part`→atomic publish + manifest + sha256 (real files); `capture` tables do not exist in `migrations/` (segment state is file-based).
5. **Tests**: `tests/system/wp06_recording.rs` (`LIVE` FFmpeg oracle: `test_ac12_recorder_1080p60_decode_oracle_pass`, `test_ac14_crashed_tail_recovery_keeps_finalized_segments_decodable`), `test_persistent_segment_store_atomic_publish_and_manifest` (`NATIVE` FS), `tests/system/recording/gates.rs::{wa06_t01..t05}` (`CONTRACT`); `integrations/capture` lib tests (`CONTRACT`).
6. **Evidence**: `integrations/capture/compatibility.md`; `artifacts/feature-validation/run_20260918_v1/results_f18.json` ("capture thật (WGC/WASAPI/hardware encoder) chỉ là CONTRACT — real Windows capture soak NOT_RUN"); `spikes/SP-07-recording/evidence/run.json`; `docs/architecture/spikes/SP-07-recording.md:16-23`.
7. **Missing/gap**: no WGC/WASAPI device I/O, no real screen content, no standalone recorder binary, no production registration. `SUPPORT_MATRIX.md:36` ("Record 1080p60 STABLE") describes the FFmpeg synthetic oracle, not screen capture.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I12 — WGC / WASAPI native capture primitives
1. **Purpose**: Windows Graphics Capture + WASAPI loopback/mic acquisition feeding the encoder.
2. **Entrypoint**: **ABSENT**.
3. **Adapter/integration**: none. `src/video/mod.rs` is a `Frame`/`FrameQueue` model; `src/audio/mod.rs:21-240` is `AudioRoute/AudioTrack/AvSyncMonitor` bookkeeping; `src/fixture.rs:3` states verbatim: "Real Windows Graphics Capture, WASAPI and hardware encoders are backend [work]". Repo-wide search for `WGC|Windows.Graphics.Capture|WASAPI|AudioClient|IUIAutomation|dxgi` finds only documents and comments.
4. **Persistence**: none.
5. **Tests**: none for device I/O; only contract/model tests (`tests/system/recording/gates.rs`, capture lib tests).
6. **Evidence**: `docs/architecture/spikes/SP-07-recording.md:16-17,23` ("WASAPI ... chưa chạy loopback test"; "WGC ... chưa chạy capture code").
7. **Missing/gap**: the entire native capture layer; it is a precondition for any honest "record the desktop" claim.
8. **Verdict**: `ABSENT`.

---

#### I13 — Film pipeline (record → edit → master)
1. **Purpose**: cinematic sequence from ingested assets to a rendered master.
2. **Entrypoint**: **ABSENT**; only `tests/system/wp11_unreal_cinematic.rs` exercises `FrameSequenceClipRenderer`/`MasterEncoder` directly.
3. **Adapter/integration**: `integrations/wind-integration-unreal` (`src/render.rs`, `src/timeline.rs`, `src/sequence.rs`).
4. **Persistence**: frame manifests + FFmpeg master sidecars (concat list) on disk.
5. **Tests**: wp11 (`CONTRACT` for sequence/checkpoint; `LIVE` FFmpeg for master export/`require_hd1080p60`).
6. **Evidence**: `docs/development/target-v1/WA07-engines-research.md`; `tests/system/engine_recovery/gates.rs`.
7. **Missing/gap**: frames are synthetic fixtures; no Unreal MRQ render; no host/CLI pipeline.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I14 — Course pipeline
1. **Purpose**: episode/chapter schema, isolated worktree rehearsal, take recording, retake, export bundle.
2. **Entrypoint**: **ABSENT**. `runtime/wind-runtime/src/course/{pipeline.rs:128,runner.rs,schema.rs}` is `pub` but no binary calls it; `wind` has no `course` command.
3. **Adapter/integration**: `runtime/wind-runtime/src/course` over `wind-capture` + `wind-integration-vscode` (fixture).
4. **Persistence**: episode bundle files (master MP4 + manifest + script + code snapshots + evidence) on disk; `sha256_hex` in `course/pipeline`.
5. **Tests**: `tests/system/wp07_course_pilot.rs` (6 tests: `test_course_schema_and_script_revisions`, `test_prepare_and_rehearsal_isolated_worktree` — real PowerShell test command, `test_record_with_chapter_markers_and_vscode_actions` — FFmpeg real + VS Code fixture, `test_ac17_retake_single_chapter_preserves_history_and_assembles_selected_take`, `test_course_export_bundle_contains_all_deliverables` — FFmpeg decode oracle, `test_ac13_native_1600p60_profile_independent_aspect`) — mixed `CONTRACT`/`LIVE`, all test-only.
6. **Evidence**: `docs/development/target-v1/WA07-engines-research.md`; no `artifacts/` course run found at HEAD.
7. **Missing/gap**: no CLI/control method; VS Code actions are fixture; `SUPPORT_MATRIX.md` makes no course claim.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I15 — Schedule / long-task recovery
1. **Purpose**: durable schedules, occurrence dedupe, missed-run policy, admission/fair queue, checkpointed workflows.
2. **Entrypoint**: **ABSENT**. `runtime/wind-runtime/src/schedule/{engine.rs:117,ledger.rs,checkpoint.rs,admission.rs}` is `pub`; no binary calls it (`rg` over `apps/` finds nothing).
3. **Adapter/integration**: `runtime/wind-runtime/src/schedule/**`.
4. **Persistence**: JSON file ledgers (`DurableScheduleLedger`, `DurableCheckpointLedger` opened on a path in tests; `wp08:35,48,65`); no SQLite migration.
5. **Tests**: `tests/system/wp08_schedule_recovery.rs` (5 tests: `test_ac18_schedule_occurrence_deduplication_on_restart`, `test_ac18_missed_run_policy_handling`, `test_ac18_interactive_job_parks_on_locked_session`, `test_ac06_fair_queue_quota_waiting_releases_worker_slot`, `test_durable_checkpoint_resume_across_simulated_crash`) — `CONTRACT`; in-module tests (commit `74e04d0` "test(runtime): cover schedule job and occurrence contracts"); `tests/system/wp03_goal_deliverable.rs::test_fair_worker_and_resource_queue` (`CONTRACT`).
6. **Evidence**: commit `74e04d0`; `docs/development/target-v1/WA10-production-release.md` (soak).
7. **Missing/gap**: no host scheduler loop, no control method, durable ledger is JSON not the SQLite authority.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I16 — Delegation / task DAG / worker pool
1. **Purpose**: parent→child task graph, leases/fencing, budget reservation, resource arbitration, worktrees.
2. **Entrypoint**: **ABSENT**. `capabilities/agent/wind-agent/src/lib.rs:38-39` exports `scheduler`/`tasks`, but `runtime/wind-runtime/src/composition` and `facade` contain no scheduler/worker reference (`rg` confirms); the desktop explicitly states "worker delegation is not exposed by the control API yet" (`apps/desktop/src/delegation.rs:66`).
3. **Adapter/integration**: `capabilities/agent/wind-agent::{scheduler,tasks,budget}` + `capabilities/workspace/wind-workspace::{resources,worktrees}`.
4. **Persistence**: `task_specs`, `task_edges`, `task_assignments`, `worker_results`, `budget_reservations` (`0006`).
5. **Tests**: `tests/system/delegation/{task_dag,worker_fencing,resource_arbitration,budget,recovery_context}.rs` (`CONTRACT`; e.g. `wa04_t01_late_result_is_fenced_and_the_winner_survives`, `wa04_t02_two_editors_are_serialized_without_data_loss`, `wa04_t03_retry_does_not_reserve_twice_or_reset_the_total`, `wa04_t04_restart_blocks_new_assignments_while_a_child_runs`, `wa04_t06_cycle_is_rejected_before_scheduling`).
6. **Evidence**: `docs/development/target-v1/WA04-delegation-resources.md`; `artifacts/evidence/target-v1/WA00/...`.
7. **Missing/gap**: no production dispatch; child tasks are durable objects only.
8. **Verdict**: `DEV_OR_TEST_ONLY`.

---

#### I17 — Diagnostics / `wind doctor`
1. **Purpose**: toolchain/config/workspace/schema/disk checks, redacted export.
2. **Entrypoint**: CLI `apps/cli/src/lib.rs:442` → `commands/doctor.rs:14` → `runtime/wind-runtime/src/diagnostics/doctor.rs:120` (`run_doctor`); `wind --debug` logging `apps/cli/src/lib.rs:49-52`.
3. **Adapter/integration**: `runtime/wind-runtime/src/diagnostics/**` + `platform/wind-platform/src/observability`.
4. **Persistence**: none (reports only).
5. **Tests**: `runtime/wind-runtime/tests/app_lifecycle.rs:185-255` (`CONTRACT`); `apps/cli/tests/p30_doctor_errors_debug.rs` (`PROCESS`); `apps/cli/tests/p33_windows_acceptance.rs::{ac02_doctor_valid_environment,ac12_deterministic_json_output}` (`PROCESS`).
6. **Evidence**: `artifacts/evidence/target-v1/WA01/20260917T200708Z-0382b02` (disk floor in doctor); `docs/operations/target-v1/recovery-runbook.md`.
7. **Missing/gap**: none blocking; runbook incident automation lives in the unreachable supervisor library (C21).
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

#### I18 — Backup / restore
1. **Purpose**: online snapshot/backup, inspection, restore.
2. **Entrypoint**: CLI `apps/cli/src/lib.rs:538` → `commands/backup.rs:24`; library `wind_runtime::{create_backup,inspect_backup,restore_backup}` (`runtime/wind-runtime/src/lib.rs:68-71`) over `adapters/wind-adapters/src/persistence/backup.rs`.
3. **Adapter/integration**: `platform/wind-platform/src/{backup,restore}` + adapters.
4. **Persistence**: backup manifest + copied DB/artifacts under `<runtime_root>/backups`.
5. **Tests**: `runtime/wind-runtime/tests/durable_runtime.rs::g02_backup_restore_roundtrip` (`CONTRACT`); `apps/cli/tests/session_cli.rs::cli_artifact_and_backup_roundtrip` (`PROCESS`); `tests/system/restore/gates.rs::wa10_t02_restore_holds_an_unknown_external_effect_instead_of_replaying_it` (`CONTRACT`); P33 `ac09` (session recovery) (`PROCESS`).
6. **Evidence**: `evidence/g02/{demo.json,run.json}`; `docs/operations/target-v1/backup-restore.md`.
7. **Missing/gap**: external-effect unknown semantics are contract-tested only (FND/WA10 notes); automated scheduled backup lives in the unreachable supervisor library.
8. **Verdict**: `PRODUCTION_REACHABLE`.

---

## 3. Verdict summary

Coverage: **42 units** (24 core/catalog rows C01–C24 + 18 product/integration rows I01–I18).

| Verdict | Count | Units |
|---|---|---|
| `PRODUCTION_REACHABLE` | **19** | C01–C14, C19, C20, C22, I17, I18 |
| `DEV_OR_TEST_ONLY` | **16** | C15–C18, C21, C23, C24, I07, I08, I09, I10, I11, I13, I14, I15, I16 |
| `FIXTURE_ONLY` | **6** | I01, I02, I03, I04, I05, I06 |
| `ABSENT` | **1** | I12 (WGC/WASAPI) |
| `UNKNOWN` | **0** | — |

Production binaries and what they can actually do at HEAD:

- `wind` — chat/run/task coding (C09), sessions (C08), tools/approvals (C05/C06), models/auth/router admin (C13), control client (C10), doctor (I17), backup (I18), deps/lint gates. No course, schedule, capture, integrations, memory, skills, evolution, meshy, blender, unreal, unity commands exist in the CLI enum (`apps/cli/src/lib.rs:69-220`).
- `wind-host` — durable runtime + control plane (C10/C11); `task_execute` reaches the coding loop (C09); grants/emergency stop (C05).
- `wind-desktop` — probe + health/list control shell (C22); no renderer, no feature views (C23).
- `wind-router` — real provider dispatch service (C13) with durable store and live evidence.
- `wind-supervisor` — host process supervision only (C19); its installer/promotion library is unreachable (C21).

---

## 4. Top gaps blocking later phases (tied to matrix rows)

1. **Integration crates are test-only dependencies.** `browser/desktop/vscode/mcp/research/unity/unreal/blender` and `wind-integration-host` exist only in `wind-runtime`'s dev-dependency closure (`runtime/wind-runtime/Cargo.toml:39-50`); `wind-host`/`wind-desktop` cannot link them. Blocks all production claims for I01–I10 and C24. (FND-01.)
2. **Fixture-only backends where a native backend is required.** `integration.toml` declares `backend = "fixture"` for browser, desktop, VS Code and MCP (`integrations/*/integration.toml`): I01–I05. `SUPPORT_MATRIX.md` claims `VS Code STABLE`, `Edge STABLE` on this basis.
3. **No production registration path for integration tools.** The production registry has 28 builtin tools (`adapters/wind-adapters/src/tools/concrete/mod.rs:29-59`) and no `ExecutionGate` integration; even a real Blender/MCP backend could not be dispatched. C06/C24/I05/I07.
4. **Memory/skills persistence and call sites are absent.** Catalog declares `memory_entries`, `evidence_links`, `skill_versions`, `skill_installations` (`capability-catalog.json:325-328,490-493`) but no `migrations/sqlite/*.sql` creates them; no host/CLI call site. C15, C16.
5. **Evolution/evaluation are unreachable product loops.** `runtime/wind-runtime/src/evolution/**` is only exercised by tests; the supervisor has no `promote`/`rollback`/`bundle` CLI (`apps/supervisor/src/args.rs:46-105`); `BetaLabView` is a view model with no control method. C17, C18, C21, C23.
6. **Schedule, course, film and capture have no shipped entrypoint.** No CLI command, no control method, no composition wiring for `runtime/wind-runtime/src/{schedule,course}` or `wind-capture`. I11, I13, I14, I15.
7. **WGC/WASAPI do not exist.** No `Windows.Graphics.Capture`/`WASAPI` code anywhere; the "native recorder" encodes an FFmpeg `testsrc2` pattern (`integrations/capture/src/media/mod.rs:137`). I11, I12. `SUPPORT_MATRIX.md:36` overstates this as "Record 1080p60 STABLE".
8. **Release artifact packages only `wind.exe`.** `dist/wind-windows-x64.zip` contains one file; host/desktop/router/supervisor are not packaged, contradicting `SUPPORT_MATRIX.md:48-49`. C20, C21.
9. **Live provider acceptance is manual and `#[ignore]`.** `g03_live_smoke`, `wp03::fx01_live_host_model_edits_workspace_and_passes_verifier`, `router_live_smoke` are all opt-in; the strongest live evidence is dated 2026-09-17 (`evidence/router-live-smoke/20260917T194159Z/report.json`, `evidence/g03/live-smoke.txt`). C09, C13.
10. **Crash-recovery windows remain partial.** `FX01_Completion_Report.md` marks `CRASH_RECOVERY PARTIAL`: ambiguous `RUNNING` executions are quarantined `NEEDS_RECONCILIATION` rather than resumed; effect-after-dispatch/verifier-before-terminal windows are not forced. C09, C10.
11. **Delegation scheduler never reached production.** `wind-agent::{scheduler,tasks}` and the `0006` tables are test-only; the desktop says delegation is not exposed by the control API. C08, I16.
12. **Supervisor release/promotion/installer library has no caller.** Bundle/upgrade/rollback/recovery/runbook are library + tests only; `scripts/install.ps1` installs only `wind.exe`. C19, C20, C21.
13. **The plugin launcher is E2E-tested but not wired.** `PluginProcessLauncher` + `ensure_running_process` pass a real process test (`wp03` AC07) yet no production registry composes them; the legacy `ensure_running` path still only flips state (`integrations/wind-integration-host/src/plugin.rs:240-250`). C24.
14. **Google provider path unimplemented.** `composition/providers.rs:205-211` rejects `protocol = "google"` at startup; cost policy defaults to `FreeOnly` (`:228`). C13.
15. **Production reachability is not CI-guarded.** Nothing in `tests/` fails when an integration crate is left as a dev-dependency; `tests/architecture/*` guards import direction and file size but not "capability linked to shipped binary". Every row above can regress silently. C24, architecture tests.

---

## 5. Limits of this audit

- No test was run. All test classifications come from reading the test source and Cargo target declarations; a test may pass or fail today, which this document does not assert.
- `cargo tree` was run at HEAD `410180e` with `--locked --offline`; closure lists above are exact for that command. `cargo build --workspace` compiles every workspace member (including integration crates) and therefore does **not** prove host reachability; the audit used per-package `cargo tree -e normal` for that.
- Line numbers for `apps/cli/src/lib.rs` dispatch arms reflect HEAD `410180e`; the P00 baseline artifact folder records `ed8f01f` where the WP03 control changes landed (`artifacts/product-completion/P00/20260921T164636Z-ed8f01f/logs/commit-log.txt`).
- Two `UNKNOWN` risks were resolved as follows without code execution: (a) whether integration crates were normal deps — resolved by `cargo tree -p wind-host -e normal`; (b) whether memory/skills tables exist — resolved by scanning all seven migrations. No `UNKNOWN` verdicts remain.
- The P00 runner state at audit time: `artifacts/product-completion/P00/runner/a01-build/state.json` still says `RUNNING` (started 2026-09-21T17:09Z, deadline 18:09Z) with empty `exitcode.txt`, while its `stderr.log` shows `Finished dev profile ... in 1m 16s` against the candidate worktree `D:\code_ca_nhan\WindAgent-p00-candidate`. The runner's final baseline verdict is therefore **not established by this document**; it belongs to the P00 baseline report.

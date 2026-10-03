# tests

Mọi test nằm cạnh chủ sở hữu capability và được đăng ký thành cargo target; file
không có runner không phải coverage. Layout theo capability hiện hành
(`Cargo.toml` `[workspace].members`, 38 crate).

| Suite | Vị trí (cargo target) | Nội dung |
|---|---|---|
| Kernel | `core/kernel/wind-kernel/tests/{domain_contract,kernel_purity}.rs` | typed ID, error taxonomy, purity (không infra) |
| Protocol | `core/protocol/wind-protocol/tests/{contracts,schema_drift,dependency_rules}.rs` | envelope roundtrip, schema drift, dependency rule |
| Agent turn state | `agent/wind-agent/tests/{turn_state_machine,completion,budget_tests}.rs` | transition hợp lệ, completion/termination, budget |
| Session lifecycle/recovery | `infrastructure/adapters/wind-adapters/tests/{session_lifecycle,session_recovery,working_set_store,workspace_registry,agent_cas}.rs` | lifecycle, restart recovery, working set, CAS |
| Model | `services/router/wind-model/tests/{model_contract,model_schema_drift,stream_invariants,model_access_policy,provider_reliability,catalog_tests,limiter_tests,router_tests}.rs` | catalog, schema drift, stream invariant, access policy, reliability, limiter |
| Router service | `services/router/wind-router/tests/*.rs` (17 file) | request lifecycle, SSE, quota pool, persistence/recovery, multiprocess, live smoke (ignored) |
| Context | `agent/context/wind-context/tests/{context_assembly,context_pack,context_planner,evidence_foundation}.rs` | assembly, pack, planner, evidence/provenance |
| Code intelligence | `infrastructure/adapters/wind-adapters/tests/code_index_{rust,python,incremental}.rs` | L1/L2 facts, incremental index, Python pack |
| Planner routing/acceptance | `infrastructure/adapters/wind-adapters/tests/{planner_routing,p21_acceptance,p21_closed_loop,p21_mutation_gate,p20_symbol_tools,p20_verification_targets}.rs` | P14/P18/P20/P21 routing + closed loop + mutation gate |
| Tooling / execution | `runtime/execution/wind-tooling/tests/intent_reconciliation_tests.rs`, `infrastructure/adapters/wind-adapters/tests/{tool_pipeline,tool_ledger,verification,windows_sandbox}.rs` | intent reconcile, pipeline, ledger, verification, sandbox |
| Security | `runtime/security/wind-security/tests/{policy,sandbox_preflight,credential_masking}.rs` | allow/ask/deny, sandbox preflight, mask credential |
| Workspace | `runtime/workspace/wind-workspace/tests/path_authority.rs`, `infrastructure/platform/wind-platform/tests/handle_relative.rs` | traversal/junction/reparse, handle-relative |
| Platform | `infrastructure/platform/wind-platform/tests/{migrations,transactions,config_contract,log_contract,ipc_pipe}.rs` | SQLite mechanics, transaction, config, logging, named pipe |
| Persistence / adapters | `infrastructure/adapters/wind-adapters/tests/*.rs` | repositories, artifacts, events, providers, secrets, backup, control, integration |
| Integrations | `integrations/sdk/wind-integration-sdk/tests/rpc_tests.rs`, `integrations/host/wind-integration-host/tests/{gate_tests,host_tests}.rs`, `features/browser/wind-integration-browser/tests/`, `features/desktop-control/wind-integration-desktop/tests/`, `features/coding/wind-integration-vscode/tests/` | RPC contract, plugin gate, browser/desktop/VS Code bridge |
| Runtime + CLI | `runtime/wind-runtime/tests/*.rs` (11 file), `apps/cli/tests/*.rs` (19 file), `apps/host/tests/control_e2e.rs`, `tests/system/wp02_provider_cost.rs` | facade lifecycle, durable runtime, CLI contract, control plane E2E |
| System (P01–P04, WP01–WP14) | `tests/system/` — xem bên dưới | end-to-end / acceptance |
| Architecture | `tests/architecture/*.rs` (8 suite, đăng ký bởi `tests/architecture/crates/wind-architecture-tests`) | 8 gate kiến trúc |
| Acceptance script | `tests/acceptance/*.ps1` | G01 clean flow, P23 install, P21 campaign spec, benchmark spec |
| Python contracts | `schemas/tests/`, `python/tests/` | schema và protocol fixture contracts |

## `tests/system/` — 11 suite dir + 22 file

Suite dạng thư mục (target `[[test]]` trỏ vào `tests/system/<dir>/…`):

| Thư mục | Chủ đề |
|---|---|
| `delegation/` | task DAG, worker fencing, resource arbitration, budget, recovery context |
| `engine_recovery/` | engine recovery gate |
| `integration_gate/` | gate pipeline + browser/desktop/MCP/conformance |
| `memory_skills/` | memory + skills gate |
| `recording/` | recording gate |
| `beta_isolation/` | beta isolation gate |
| `promotion/` | promotion/release authority gate |
| `installation/` | installation gate |
| `upgrade/` | upgrade gate |
| `restore/` | restore gate |
| `soak/` | soak gate |

File (target `[[test]]` trỏ thẳng vào `tests/system/<file>.rs`):

| Nhóm | File trong `tests/system/` | Crate đăng ký |
|---|---|---|
| P01 (3) | `tests/system/p01_execution_lifecycle.rs`, `tests/system/p01_mission_contract.rs` | `apps/host` |
| | `tests/system/p01_desktop_mission.rs` | `apps/desktop-app` |
| P02 (2) | `tests/system/p02_durable_execution.rs`, `tests/system/p02_credential_durability.rs` | `apps/host` |
| P03 (2) | `tests/system/p03_execution_broker.rs`, `tests/system/p03_integration_dispatch.rs` | `apps/host` |
| P04 (1) | `tests/system/p04_desktop_alpha.rs` | `apps/desktop-app` |
| WP (14) | `tests/system/wp01_foundation.rs` … `tests/system/wp14_release_v1.rs` | `runtime/wind-runtime` (WP01, WP05–WP14), `apps/desktop` (WP04), `apps/host` (WP03), `services/router/wind-router` (WP02 — `tests/system/wp02_provider_cost.rs`) |

## 8 architecture gate

Tám suite trong `tests/architecture/`: dependency direction, forbidden imports,
cyclic dependencies, module boundaries, file size, public surface, AI
navigation và wiring. Chi tiết: [tests/architecture/README.md](architecture/README.md).

## Chạy

```powershell
powershell -File scripts/test.ps1                    # rust + dependency + schema + catalog + python
cargo test --workspace --locked --all-features
cargo test -p wind-architecture-tests --no-fail-fast
uv run --locked pytest
```

Fixture dùng chung: `tests/architecture/metadata.valid.json` /
`tests/architecture/metadata.violation.json` và crate dev-only
`tests/support/wind-fixtures`.

## Catalog drift

`python scripts/generate-capability-catalog.py --check` chạy trong
`scripts/test.ps1` và FAIL khi một capability manifest (ví dụ
`core/kernel/CAPABILITY.toml`) đổi mà chưa regenerate
`docs/architecture/capability-catalog.json`.

## Evidence

- Baseline: `artifacts/evidence/target-v1/`.
- G00: [evidence/g00](../evidence/g00/README.md); G02: `evidence/g02/run.json`; G03: `evidence/g03/run.json`.
- Router live smoke: `evidence/router-live-smoke/`.

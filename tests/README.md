# Tests

Tests live with the owner and are registered as cargo targets; files without a
runner are not coverage. Layout is the WA02 capability layout.

| Suite | Location (cargo target) | Content |
|---|---|---|
| Kernel contracts | `kernel/wind-kernel/tests/{domain_contract,kernel_purity}.rs` | typed IDs, error taxonomy, purity (no infra) |
| Agent turn state | `capabilities/agent/wind-agent/tests/{turn_state_machine,completion}.rs` | valid transitions, completion/termination |
| Session lifecycle/recovery | `adapters/wind-adapters/tests/{session_lifecycle,session_recovery,working_set_store}.rs` | lifecycle, restart recovery, working-set persistence |
| Model contracts | `services/router/wind-model/tests/{model_contract,model_schema_drift,stream_invariants,model_access_policy,provider_reliability}.rs` | catalog, schema drift, stream invariants, access policy |
| Router service | `services/router/wind-router/tests/*.rs` | request lifecycle, SSE, quota pool, persistence/recovery, multiprocess |
| Context | `capabilities/intelligence/context/wind-context/tests/{context_assembly,context_pack,context_planner,evidence_foundation}.rs` | assembly, pack, planner, evidence/provenance |
| Code intelligence | `adapters/wind-adapters/tests/code_index_{rust,python,incremental}.rs` | L1/L2 facts, incremental index, Python pack |
| Planner routing/acceptance | `adapters/wind-adapters/tests/{planner_routing,p21_acceptance,p21_closed_loop,p21_mutation_gate}.rs` | P14/P18/P21 routing + closed loop + mutation gate |
| Tooling / execution | `adapters/wind-adapters/tests/{tool_pipeline,tool_ledger,verification,windows_sandbox}.rs` | pipeline, ledger, verification, sandbox |
| Security | `capabilities/security/wind-security/tests/{policy,sandbox_preflight}.rs` | allow/ask/deny, sandbox preflight |
| Workspace | `capabilities/workspace/wind-workspace/tests/path_authority.rs`, `platform/wind-platform/tests/handle_relative.rs` | traversal/junction/reparse, handle-relative |
| Platform | `platform/wind-platform/tests/{migrations,transactions,config_contract,log_contract}.rs` | SQLite mechanics, transactions, config, logging |
| Protocol | `protocol/wind-protocol/tests/{contracts,schema_drift}.rs` | envelope roundtrip, deterministic schema |
| Persistence / adapters | `adapters/wind-adapters/tests/*.rs` | repositories, CAS, approvals, artifacts, events, providers |
| Runtime + CLI | `runtime/wind-runtime/tests/*.rs`, `apps/cli/tests/*.rs` | facade lifecycle, durable runtime, CLI contracts |
| Architecture | `tests/architecture/*.rs` (registered by `crates/wind-architecture-tests`) | dependency direction, forbidden imports, cycles, file size, module boundaries, public surface, AI navigation |
| Python contracts | `schemas/tests/`, `python/tests/` | schema and protocol fixture contracts |

Run everything from the repository root:

```powershell
powershell -File scripts/test.ps1        # rust + dependency + schema + catalog + python
cargo test --workspace --locked --all-features
uv run --locked pytest
```

Fixture dùng chung: `tests/architecture/metadata.{valid,violation}.json`;
`tests/acceptance/` là entrypoint acceptance (script + report).

## Catalog drift

`scripts/generate-capability-catalog.py --check` runs inside `scripts/test.ps1`
and fails when a `CAPABILITY.toml` change was not regenerated into
`docs/architecture/capability-catalog.json`.

## Evidence

- WA00/WA01 baseline: `artifacts/evidence/target-v1/`.
- WA02 migration evidence is recorded in
  `docs/development/target-v1/progress/WA02.md` and the phase run directory.

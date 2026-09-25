# wind-runtime — Composition Root (P12)

`wind-runtime` is the **only** place that knows the whole graph. It wires
capability cores (`core/kernel/`, `core/protocol/`, `agent/`, `services/router/`,
`runtime/execution/`, `runtime/security/`, `runtime/workspace/`), the adapter
package (`infrastructure/adapters/wind-adapters/`), platform services
(`infrastructure/platform/wind-platform/`), the persistence bridge and provider
configuration into one runtime, and exposes it through five typed facades:

```text
WindRuntime
├── agents      chat turns + coding loop
├── sessions    lifecycle commands, history, snapshots
├── models      catalog, provider config, usage totals
├── tools       schemas, approvals, tool ledger
└── artifacts   artifact writes, integrity, backups
```

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Startup order / bootstrap failure handling | `src/bootstrap/app.rs` |
| Lifecycle states (`BOOTSTRAPPING` → `READY` → `STOPPED`) | `src/bootstrap/lifecycle.rs` |
| Stable id source (id sequence seeding) | `src/bootstrap/id_source.rs` |
| Error taxonomy surfaced to clients | `src/bootstrap/error.rs` |
| Which services are wired and in what order | `src/composition/runtime_builder.rs` |
| Storage paths / durability / ownership | `src/composition/repositories.rs` |
| Provider config → catalog → adapters → gateway → agent | `src/composition/providers.rs` |
| Router service (standalone `wind-router` client) wiring | `src/composition/router_service.rs` |
| Integration host / MCP wiring | `src/composition/integrations.rs` |
| Health probes + startup summary | `src/composition/health.rs` |
| Test-support wiring (not part of the production graph) | `src/composition/test_support.rs` |
| Tool pipeline / approvals / sandbox / coding loop wiring | `src/composition/tooling.rs` |
| Port adapters (workspace handle, spill, tool dispatch) | `src/composition/adapters.rs` |
| Startup recovery summary | `src/composition/recovery.rs` |
| Session lifecycle command handling | `src/composition/session_commands.rs` |
| `turn.submit` / `turn.cancel` command handling | `src/composition/chat_commands.rs` |
| Control plane: pipe/transport/server/handler + contract | `src/control/` |
| Course pipeline / runner / schema | `src/course/` |
| Evolution loop: grader, memory, redaction, rollback, skills | `src/evolution/` |
| Schedule engine, job, ledger, admission, checkpoint | `src/schedule/` |
| Mission (multi-step run) contract | `src/application/mission.rs` |
| Interrupt propagation across the graph | `src/interrupt.rs` |
| Public operation surface (what clients call) | `src/facade/` |
| Doctor checks / schema aggregation | `src/diagnostics/` |

Clients (today: `apps/cli`) must only depend on this crate's facade surface.
They never receive storage, repositories, the gateway, provider clients or
credential material.

## Chạy test

```text
cargo test -p wind-runtime --locked        # G02 lifecycle/recovery + G03 chat + G04 e2e
cargo test -p wind-runtime --test g04_e2e -- --test-threads=1
cargo test -p wind-runtime --test p21_closed_loop
```

The suites moved here from `wind-app` at P12 and were migrated to the facades
at P13 (no behavior change); they exercise the full vertical slice (real
SQLite, real filesystem, scripted provider) through `WindRuntime`, never
through a storage handle.

# wind-runtime — Composition Root (P12)

`wind-runtime` is the **only** place that knows the whole graph. It wires
capability cores (`core/*`), adapters (`adapters/*`), platform services
(`platform/*`), the persistence bridge and provider configuration into one
runtime, and exposes it through five typed facades:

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
| Error taxonomy surfaced to clients | `src/bootstrap/error.rs` |
| Which services are wired and in what order | `src/composition/runtime_builder.rs` |
| Storage paths / durability / ownership | `src/composition/repositories.rs` |
| Provider config → catalog → adapters → gateway → agent | `src/composition/providers.rs` |
| Tool pipeline / approvals / sandbox / coding loop wiring | `src/composition/tooling.rs` |
| Port adapters (workspace handle, spill, tool dispatch) | `src/composition/adapters.rs` |
| Startup recovery summary | `src/composition/recovery.rs` |
| Session lifecycle command handling | `src/composition/session_commands.rs` |
| `turn.submit` / `turn.cancel` command handling | `src/composition/chat_commands.rs` |
| Public operation surface (what clients call) | `src/facade/` |
| Doctor checks / schema aggregation | `src/diagnostics/` |
| Pre-P12 handle methods (transitional, P13 removes) | `src/composition/legacy.rs` |

Clients (today: `apps/cli`) must only depend on this crate's facade surface.
They never receive storage, repositories, the gateway, provider clients or
credential material.

## Tests

```text
cargo test -p wind-runtime            # G02 lifecycle/recovery + G03 chat + G04 e2e
cargo test -p wind-runtime --test g04_e2e -- --test-threads=1
```

The suites moved here from `wind-app` at P12 without behavior change; they still
exercise the full vertical slice (real SQLite, real filesystem, scripted
provider) through the compatibility handle until P13 migrates them to the
facades.

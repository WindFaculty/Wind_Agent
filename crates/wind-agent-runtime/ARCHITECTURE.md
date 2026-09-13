# wind-agent-runtime — Architecture (compatibility bridge)

## Role after P04

```text
wind-app / apps-cli
        │ legacy API (unchanged names)
        ▼
crates/wind-agent-runtime        adapters + wrappers only
        │ implements ports
        ▼
core/agent/wind-agent            capability, authority, invariants
```

The crate owns **no** business decision. It converts:

| Direction | Conversion |
|---|---|
| port call → storage | owned request structs → rows + `storage.commit` |
| caller tx → port | `&WriteTx` → `TurnTransaction` (`StorageTurnTx`) |
| gateway → model port | `GatewayOutcome`/`GatewayError` → `ModelOutcome`/`ModelError`; injects `after_first_model_token` / `after_provider_completed` |
| context engine → context port | instruction/history strings ↔ `ContextRequest` |
| event store → port | `EventSpec` → draft + append; bus publication |
| legacy API → capability | wrapper structs, event pointer conversion, row conversion |

## Authority map

| Decision | Owner |
|---|---|
| valid turn transitions, completion, termination | `wind-agent` |
| atomic compare-and-set (`UPDATE ... WHERE state ...`) | `src/adapters/repository.rs`, `src/adapters/caller_tx.rs` |
| crash points (fault injection) | `src/adapters/{caller_tx,model,repository}.rs` |
| gateway routing/retry/parsing | `wind-model-gateway` (unchanged) |

## Dependency direction

```text
wind-agent  (no storage/provider)
   ^
wind-agent-runtime  → storage / event-runtime / context-core / instruction-runtime / model-catalog / model-gateway
```

- No glob re-exports: every legacy name is re-exported explicitly
  (`tests/architecture/public_surface.rs`).
- `wind-agent-runtime -> wind-workspace` debt was removed at P04: the workspace
  handle is now owned by `wind-app` (`AgentWorkspace`), and the agent only sees
  the opaque `WorkspaceContext` port.
- Removal: P12 moves the adapters/wiring to `wind-runtime`; P13 deletes this
  crate and the remaining legacy API.

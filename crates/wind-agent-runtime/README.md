# wind-agent-runtime (compatibility bridge, P04 → P13)

The agent capability lives in `core/agent/wind-agent` since P04. This crate is
the temporary bridge:

- **adapters** implement the `wind-agent` ports over the existing concrete
  infrastructure (`wind-storage`, `wind-model-gateway`, `wind-model-catalog`,
  `wind-context-core`, `wind-instruction-runtime`, `wind-event-runtime`);
- **compat API** keeps the pre-P04 public type and method names
  (`AgentRuntime`, `CodingLoop`, `VerificationRunner`, `TurnCreation`, ...) so
  `wind-app`/`apps/cli` keep working unchanged.

At P12 the composition root moves to `wind-runtime`; at P13 this crate is
deleted. New code must target `wind-agent`, not this crate.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Agent semantics (loop/completion/termination/state) | `core/agent/wind-agent/` — not this crate |
| Storage transaction adapter for agent commits | `src/adapters/repository.rs` |
| Caller transaction adapter (`turn.submit`/`turn.cancel`) | `src/adapters/caller_tx.rs` |
| Model gateway adapter + crash points | `src/adapters/model.rs` |
| Context engine adapter | `src/adapters/context.rs` |
| Event bus adapter | `src/adapters/events.rs` |
| Session reader adapter | `src/adapters/sessions.rs` |
| Legacy public API wrappers | `src/compat.rs` |

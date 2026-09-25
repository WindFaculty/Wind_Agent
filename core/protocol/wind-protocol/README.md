# wind-protocol

External wire protocol (P11): the serialization contract that crosses the
process boundary. Owned items were moved out of `wind-contracts`; the
compatibility bridge was removed at P13.

This crate contains only envelopes, the protocol error taxonomy, the frozen
version constants and deterministic JSON Schema generation. It never contains a
business service, repository, state machine or routing policy — capability
semantics stay in the owning capability crate.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| `CommandEnvelope` shape / payload rules | `src/command.rs` |
| Event envelope / event-kind grammar / durability | `src/event.rs` |
| Control plane envelope (control request/reply) | `src/control.rs` |
| `CommandReceipt`, disposition, event cursor | `src/receipt.rs` |
| `ContractError` taxonomy | `src/error.rs` |
| JSON Schema generation (`schemas/*.schema.json`) | `src/schema.rs` |
| Schema version / protocol version constants | `src/version.rs` (from `wind-domain` at P13) |
| Model protocol schema | `services/router/wind-model/src/schema.rs` |
| Envelope roundtrip + golden fixtures | `tests/contracts.rs` |
| Deterministic generation + committed schema drift | `tests/schema_drift.rs` |
| Dependency allowlist + no infrastructure imports | `tests/dependency_rules.rs` |

## Ownership

- This crate freezes wire vocabulary (command/event/receipt) and rejects unknown
  versions or fields before any mutation happens.
- Everything is deterministic: `schema::generate_all()` is byte-stable and CI
  fails on drift (`wind schema check`, `tests/schema_drift.rs`).
- `schemas/model-protocol.schema.json` belongs to `wind-model`; `wind-runtime`
  and the CLI compose the two owner generators for `wind schema generate|check`.

## Not owned here

- Any business rule about what a command means (capability crates).
- State machines, repositories, routing policy, provider identity.
- Test doubles (`wind-fixtures`).

## Chạy test

```text
cargo test -p wind-protocol --locked     # envelope contracts + schema drift
cargo test -p wind-model --locked        # model protocol schema drift
cargo run -p wind-cli -- schema check --dir schemas
```

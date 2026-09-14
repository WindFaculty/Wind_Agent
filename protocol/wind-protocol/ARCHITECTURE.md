# wind-protocol — architecture

## Authority

| Decision | Owner |
|---|---|
| Is a command envelope well-formed and current? | `command::CommandEnvelope::validate` |
| Which command kinds exist and what payload they require? | `command::CommandKind` |
| Is an event envelope valid (kind grammar, sequence, version)? | `event::{EventEnvelope, EventKind}` |
| Is a receipt internally consistent? | `receipt::{CommandReceipt, EventCursor}` |
| What are the committed schema artifacts? | `schema::generate_all` |

## Invariants

1. **Version strictness** — unknown `schema_version` is rejected; serialization
   never guesses.
2. **Deterministic generation** — same Rust source produces byte-identical JSON;
   `schemas/*.schema.json` drift fails CI.
3. **No secrets** — envelope errors never echo payload content (LOG-005).
4. **Wire-only** — no business service, repository, state machine or routing
   policy; enforced by `tests/dependency_rules.rs` and the per-crate policy.
5. **Owner split** — protocol schemas here, model protocol schema in
   `wind-model`; aggregation lives in `wind-runtime::diagnostics::schema`
   (used by the CLI).

## Dependency position

```text
  wind-kernel
        |
        v
  wind-protocol
        |
        +--> consumed by core capabilities (wind-security, wind-session)
        +--> adapters (wind-adapters::messaging) / runtime / apps/cli
```

`wind-protocol` never depends on a capability crate; capability crates may
depend on it for the wire vocabulary they persist (`wind-security` uses
`ContractError` for policy validation). P13 removed the `wind-contracts` bridge
and moved the version value objects here from `wind-domain`.

## Tests

| Evidence | File |
|---|---|
| Command/event/receipt roundtrips + golden fixtures | `tests/contracts.rs` |
| Deterministic generation + committed schema drift | `tests/schema_drift.rs` |
| Dependency allowlist + no infrastructure imports | `tests/dependency_rules.rs` |
| Version/idempotency key contracts | `src/version.rs` unit tests |

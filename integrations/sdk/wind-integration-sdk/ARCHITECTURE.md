# wind-integration-sdk — authority

## Authority

The SDK owns the *contract vocabulary* shared by every integration: tool
definitions, handshakes, receipts, catalog discovery with version pinning, the
effect-class replay matrix, adapter call/outcome types and the conformance
harness. It owns no state, no policy and no I/O.

Business `ToolDefinition`/`Receipt` remain in `wind-tooling`
(`runtime/execution/wind-tooling`); this SDK is the integration-facing contract,
not a second policy owner.

## Invariants

- `ToolDefinition::validate` rejects an invalid manifest before admission; an
  idempotent write must declare its key and a reversible write its compensation.
- `IntegrationHandshake::negotiate` rejects a protocol/application mismatch or
  an unsupported operation before dispatch.
- `ToolCatalog::pin` returns an owned copy, so an adapter update cannot change
  the meaning of a tool a running task already pinned.
- A receipt whose effect is unknown must carry the external operation id needed
  to reconcile.
- `plan_replay` refuses an unbounded retry of a non-reversible effect.

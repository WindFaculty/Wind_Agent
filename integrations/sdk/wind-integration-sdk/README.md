# wind-integration-sdk

The WA05 integration contract kit. Contracts only: no I/O, no business policy,
no orchestrator coupling.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Tool definition + manifest validation | `src/contract.rs` |
| Handshake and version negotiation | `src/handshake.rs` |
| Receipt shape | `src/receipt.rs` |
| Catalog discovery and pinning | `src/catalog.rs` |
| Effect-class replay matrix | `src/effect.rs` |
| Adapter trait and outcome vocabulary | `src/adapter.rs` |
| Shared conformance checks | `src/conformance.rs` |
| Deterministic fixtures | `src/fixtures.rs` |
| Typed errors | `src/error.rs` |
| Schema validation subset | `src/schema.rs` |
| RPC message/reply wire contract | `src/rpc.rs` |

## Writing an adapter

1. Publish a `ToolDefinition` per operation: name/version, input/output schemas,
   effect class, resource requirements, timeout, idempotency, verification and
   optional compensation. `ToolDefinition::validate` rejects an invalid
   manifest.
2. Advertise an `IntegrationHandshake` with protocol/application versions, a
   runtime-assigned `instance_id`, the supported operations and the resource
   model.
3. Implement `IntegrationAdapter`: `tools`, `invoke`, `verify` and (for
   non-reversible effects) `reconcile`. Return `AdapterOutcome::Reconcile` when
   a response is lost; never guess.
4. Register the adapter with `wind-integration-host::IntegrationHost` under a
   `PluginManifest`. The host wires it into the catalog and the gate; the
   orchestrator policy does not change.
5. Run the conformance harness (`src/conformance.rs`) over every tool, handshake
   and receipt.

## Test entrypoint

```powershell
cargo test -p wind-integration-sdk --locked
```

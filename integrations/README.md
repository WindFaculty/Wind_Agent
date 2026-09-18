# Integrations (WA05)

Every app tool, MCP call, script and skill dispatches through **one execution
gate**. Integrations add domains (browser, desktop, MCP, generated scripts)
without touching the orchestrator: the gate owns validation, authorization,
resource leases, dispatch, receipts, verification and evidence; an adapter owns
only the mechanics of one external system.

```text
wind-integration-sdk      contracts: ToolDefinition, handshake, receipt, catalog,
                          effect-class replay matrix, conformance harness
wind-integration-host     the single gate, plugin lifecycle, framed RPC, host
wind-integration-browser  navigate/observe/interact/download/submit + reconcile
wind-integration-desktop  accessibility bridge, guarded coordinate fallback
wind-integration-mcp      MCP schema/protocol validation over the same gate
wind-integration-unity    Unity C# editor bridge, domain-reload recovery
wind-integration-unreal   Unreal bridge spike, crash/reconnect, asset checkpoints
wind-integration-research research provenance, calculations, report verifier
```

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| The gate pipeline / phases | `wind-integration-host/src/gate.rs` |
| Plugin manifests, lazy start, crash isolation | `wind-integration-host/src/plugin.rs` |
| Framed RPC limits | `wind-integration-host/src/transport.rs` |
| Tool/handshake/receipt contracts | `wind-integration-sdk/src/{contract,handshake,receipt}.rs` |
| Effect-class replay matrix | `wind-integration-sdk/src/effect.rs` |
| Catalog discovery and version pinning | `wind-integration-sdk/src/catalog.rs` |
| Conformance checks | `wind-integration-sdk/src/conformance.rs` |
| Untrusted page text / secret redaction | `wind-integration-browser/src/security.rs` |
| Submit reconciliation | `wind-integration-browser/src/reconcile.rs` |
| Desktop fallback policy | `wind-integration-desktop/src/fallback.rs` |
| MCP deployment validation | `wind-integration-mcp/src/protocol.rs` |
| Gate acceptance tests (T01-T06) | `tests/system/integration_gate/` |

## Invariants

- an operation without a grant is denied before any adapter is invoked;
- a crashed/timed-out/version-mismatched plugin never stops the host, and the
  outcome is a typed failure or `OUTCOME_UNKNOWN`, never a blind retry;
- a lost submit response is reconciled by external operation id, never
  re-submitted;
- stale coordinates are never clicked: the environment is reobserved or the
  action aborts;
- untrusted page text never widens a grant and secrets never reach the model;
- one interaction owner per desktop resource, enforced by the resource lease.

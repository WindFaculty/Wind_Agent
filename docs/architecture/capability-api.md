# Capability API contract

**Owner:** Runtime composition and capability registry. **Caller:** Agent.
**Status:** target contract for P03. Capability names and inputs are typed
interfaces; they are not permission to call an implementation directly.

## Request boundary

```rust
struct CapabilityRequest {
    request_id: RequestId,
    idempotency_key: IdempotencyKey,
    mission_id: MissionId,
    operation_id: OperationId,
    capability: CapabilityName,
    resource: ResourceRef,
    input: CapabilityInput,
}

enum CapabilityOutcome {
    Completed { output: CapabilityOutput, receipt: EffectReceipt },
    Denied { reason: DenialCode },
    WaitingApproval { approval_id: ApprovalId },
    Failed { code: CapabilityErrorCode, retryable: bool },
}
```

Identity, mission ownership, trust level, and workspace authority are attached
by the runtime from authenticated state. The model may propose a capability,
resource, and typed input; it cannot set trusted identity, policy result,
approval, or audit metadata.

The API accepts one operation at a time. Long-running work returns an
operation/effect identifier and progress through the runtime. Request and
response payloads are versioned at the IPC boundary. Unknown capability names
or schema versions fail closed.

## Initial capability families

Names are stable, lowercase, and namespaced. Implementations may change without
changing the agent-facing contract.

| Family | Example operations | Input boundary |
|---|---|---|
| Files | `file.read`, `file.write`, `file.search` | Workspace-relative or registered resource reference; no open handle or adapter object. |
| Process | `process.run_typed`, `process.poll`, `process.cancel` | Registered command ID and typed arguments; no arbitrary shell text. |
| Provider | `model.complete` | Router request schema; no provider key or raw network client. |
| Browser | `browser.observe`, `browser.act` | Browser session and typed observation/action. |
| Computer | `computer.observe`, `computer.act` | Approved window/display target and typed action; see [Computer Action API](computer-use.md). |
| Remote effects | `remote.publish`, `remote.delete` | Typed destination/resource and payload reference; policy may require human approval. |

The catalog is explicit. Registering a capability requires an owner, schema,
policy mapping, broker route, audit event mapping, and tests. An integration
crate existing is not equivalent to a registered production capability.

## Policy and execution

The Capability API validates schema and caller context, then submits the
request to the Policy Engine. It dispatches only an `ALLOW` decision to the
Execution Broker. `DENY` and `REQUIRE_APPROVAL` are returned without invoking a
physical adapter. A human approval is bound to the exact request digest and
resource; changing either requires a new decision.

The agent receives the typed outcome and bounded output. It never receives a
filesystem adapter, Win32 handle, browser process object, HTTP client, policy
store, or audit writer. See [Policy and security boundary](security-boundary.md)
and [Execution Broker](execution-broker.md).

## Errors and retries

Stable errors include `INVALID_REQUEST`, `UNKNOWN_CAPABILITY`, `RESOURCE_NOT_FOUND`,
`POLICY_DENIED`, `APPROVAL_REQUIRED`, `BROKER_UNAVAILABLE`, `EFFECT_UNKNOWN`,
`TIMED_OUT`, `CANCELLED`, and `OUTPUT_LIMIT_EXCEEDED`. Retryability is explicit;
the agent must not retry an effect whose outcome is unknown unless the broker
can prove idempotency for that operation key.

## Current state

The workspace has an agent tool registry and a tool execution pipeline with
policy and platform abstractions. The P00 audit did not find production browser
or Windows desktop backends and found process execution blocked by AppContainer
registration on the audited host. P03 adds/conforms the stable capability
boundary and broker routing; this document does not claim those gaps are
already resolved.


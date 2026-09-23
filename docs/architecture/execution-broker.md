# Execution Broker and Audit Event API

**Owner:** Runtime's Execution Broker boundary. **Implementations:** physical
adapters behind broker ports. **Status:** target contract for P03.

The broker is the only mission-execution boundary allowed to invoke physical
effects. It receives a typed capability request plus a current policy decision,
validates both, selects the registered adapter, and records the effect
receipt. It is not an OS sandbox and does not make arbitrary executables safe.

## Dispatch contract

```rust
trait ExecutionBroker {
    fn execute(
        &self,
        request: AuthorizedCapabilityRequest,
    ) -> Result<BrokerOutcome, BrokerError>;
}

enum BrokerOutcome {
    Completed { receipt: EffectReceipt, output: BoundedOutput },
    Denied { receipt: AuditReceipt, reason: DenialCode },
    WaitingApproval { receipt: AuditReceipt, approval_id: ApprovalId },
    LaunchFailed { receipt: EffectReceipt, code: SafeErrorCode },
    TimedOut { receipt: EffectReceipt, effect_state: EffectState },
    Cancelled { receipt: EffectReceipt, effect_state: EffectState },
    EffectUnknown { receipt: EffectReceipt },
}
```

`AuthorizedCapabilityRequest` is constructed only after policy allows the
exact request or a valid one-time approval is consumed. The broker checks the
decision/request digest, schema version, deadline, idempotency key, resource
identity, and output limits before dispatch.

## Adapter ownership

The broker dispatches to typed ports implemented by physical adapters:

| Effect | Adapter owner |
|---|---|
| Filesystem | File Broker / filesystem adapter |
| Process and typed tools | Process Broker / platform process adapter |
| Provider request | Router and provider adapter |
| Browser lifecycle and input | Browser Broker / browser adapter |
| Windows observation and input | Desktop Broker / Win32 adapter |
| Capture and encoding | Recorder / capture adapter |
| External products | Registered integration adapter |

No caller selects an adapter implementation by path or executable name. A
missing adapter returns a typed failure and does not fall back to direct OS or
network access.

## Effect guarantees

The broker persists an operation identity before launching recoverable work and
returns receipts that link request, policy decision, approval, effect, and
result. Idempotency keys are scoped to a caller and operation type. If an
external effect may have happened but its result was not committed, report
`EffectUnknown` and reconcile; do not blindly repeat a non-idempotent action.
Cancellation reports whether the effect was stopped, had already completed, or
has an unknown state.

For durable state transitions, persistence errors are surfaced and the runtime
is marked degraded when recovery cannot safely continue. Terminal delivery is
not complete until its commit is durable. These rules are completed and
acceptance-tested in P02; documenting them does not claim current recovery is
fully conformant.

## Audit Event API

The audit writer is append-only from mission execution. Agent, renderer, and
capability implementations cannot write, edit, or delete audit storage.

```rust
struct AuditEventV1 {
    event_id: EventId,
    occurred_at: Timestamp,
    mission_id: Option<MissionId>,
    session_id: Option<SessionId>,
    task_id: Option<TaskId>,
    actor: ActorRef,
    capability: Option<CapabilityName>,
    resource_digest: Option<Digest>,
    request_digest: Option<Digest>,
    decision: Option<PolicyDecisionSummary>,
    approval_id: Option<ApprovalId>,
    effect: Option<EffectSummary>,
    result: Option<ResultSummary>,
    previous_hash: Option<Digest>,
    hash: Digest,
}
```

Events cover request received, policy allow/deny/approval, approval granted or
denied, effect started, effect completed/failed/timed out/cancelled, and
recovery/reconciliation. Secret values and full sensitive payloads are not
stored; use bounded redacted summaries and stable digests. Hash the canonical
serialized event together with `previous_hash`. Appends are ordered, durable,
and verifiable. An append failure blocks a new external effect; a result that
cannot be audited is not reported as successful.

## Current state

The source contains capability/tool pipeline, policy, platform, persistence,
and integration components, but the audit found gaps in production wiring and
Windows process execution. P03 must verify that every mission-originated
file/process/network/browser/desktop effect crosses this boundary and emits a
verifiable audit receipt.


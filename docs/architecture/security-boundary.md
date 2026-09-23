# Policy API and security boundary

**Owner:** Policy Engine. **Enforcement path:** Capability API → Policy Engine
→ Execution Broker. **Status:** target contract for P03/P04.

## Policy request and decision

Every capability request is evaluated against its canonical resource, typed
operation, authenticated actor, mission, and task context.

```rust
enum PolicyOutcome { Allow, Deny, RequireApproval }

struct PolicyDecision {
    decision_id: DecisionId,
    outcome: PolicyOutcome,
    rule_id: RuleId,
    capability: CapabilityName,
    resource: ResourceRef,
    reason: SafeText,
    risk: RiskLevel,
    approval_requirement: Option<ApprovalRequirement>,
    request_digest: Digest,
}
```

Policy returns a decision, never performs the requested effect. The broker
accepts only a decision bound to the exact request digest, resource, and policy
version. Missing, stale, malformed, or unavailable policy state means deny.

## Approval boundary

`REQUIRE_APPROVAL` suspends the exact request. The desktop displays the
operation, resource, user-visible impact, reason, and risk. Approval is made by
the authenticated human through a separate control path. It is scoped to that
request (or an explicitly bounded task grant); the agent cannot approve,
change policy, or mint an approval. Remote send, publish, delete, and remote
write operations require approval according to the policy selected for that
capability.

An approval does not itself perform the effect. The broker revalidates the
request digest and resource, consumes the approval once, executes, and records
the outcome. Expired, reused, or changed approvals fail closed.

## Resource rules

Policy evaluates canonical resource identities, not raw strings supplied by a
model. For filesystem resources, resolve and validate before authorization;
the broker repeats boundary checks immediately before opening the resource to
reduce time-of-check/time-of-use risk.

- Workspace reads and writes may be allowed within the durable workspace root.
- Explicitly registered user directories may be granted narrowly.
- Ordinary user-file reads may be allowed by policy.
- Writes outside an explicitly granted root are denied by default.
- Credential stores, browser credential databases, SSH keys, Windows security
  data, WindAgent policy/audit storage, and system directories are protected
  zones; an ordinary workspace grant cannot override them.
- Traversal, symlink/junction/reparse escape, alternate data streams, and
  case/path aliases must not widen an authorized root.

## Process and network rules

Process execution is by registered typed command ID, with a known binary,
argument schema, working-directory rule, environment allowlist, timeout,
resource limits, and network classification. Generic `cmd.exe /C ...`,
arbitrary PowerShell, and unrestricted executable paths are denied by default.
System tools are denied unless an explicit capability and policy rule permit
them.

Provider traffic is issued by the Router. Browser traffic belongs to a browser
broker/session. Generic process egress is deny-by-default. An application-level
policy cannot prove that an arbitrary native executable will not open a socket
or access other OS resources. Therefore typed-command policy is not an OS
sandbox: if the required OS containment is unavailable, the operation stays
denied. Never fall back to unrestricted execution.

## Direct-access prohibitions

- Agent code has no direct filesystem adapter or policy/audit storage access.
- Agent and model output have no direct Win32 input, browser process, or network
  client access.
- Renderer code has no credential, policy, or audit write access.
- Only the Policy Engine reads policy state; only the broker-side audit writer
  appends audit events.

UAC prompts and protected/system surfaces are denied to computer-use actions.

## Audit linkage

Every evaluation records its decision, and every dispatched operation links
that decision to the broker effect receipt. Denied and approval-waiting
requests are also recorded. See the [Audit Event API](execution-broker.md#audit-event-api).

## Current state

The workspace has a security policy crate and process sandbox code. The P00
audit observed fail-closed sandbox behavior but could not establish successful
AppContainer isolation on this machine. The policy contract must not be treated
as evidence of OS-level containment.


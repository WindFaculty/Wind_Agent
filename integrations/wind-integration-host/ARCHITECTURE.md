# wind-integration-host — authority

## Authority

The host owns the *execution gate*: the only path from a planner/renderer to an
integration. It composes the grant owner (`wind-security::grants`) and the
resource-lease owner (`wind-workspace::resources`) but owns neither. It also
owns plugin lifecycle (lazy start by capability, crash state) and the framed-RPC
limits.

## Invariants

- authorization happens before any lease, and both are revalidated immediately
  before the effect;
- a denied grant never opens a process or performs an effect;
- a malformed/oversized frame or a full queue closes the transport, not the
  host;
- a plugin manifest cannot grant itself permissions; the caller's grant set is
  the only authority;
- an operation that may have committed but whose response was lost is recorded
  as `RECONCILE_REQUIRED` with its external id and is never blindly retried.

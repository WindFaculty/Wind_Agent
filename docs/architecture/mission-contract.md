# Mission API contract

**Owner:** Wind Host / Runtime. **Client:** Wind Desktop. **Status:**
`mission_submit` is implemented and is the desktop's only submission path
(P01). The read/cancel names below remain the target; until a mission-specific
projection is needed they are served by `task_get` and `execution_cancel`.

The Mission API is the desktop's only supported way to start, inspect, and
control an agent mission. It hides task rows, queue leases, worker heartbeats,
and provider dispatch from the renderer.

## Operations

```text
mission_submit(MissionSubmit) -> MissionAccepted | MissionRejected
mission_get(MissionId)        -> MissionView | MissionNotFound
mission_cancel(MissionId)     -> MissionView | MissionRejected
```

`task_create` remains an internal lifecycle operation and does not imply
execution: it accepts `mode` and `workspace_root` only, and it never carries a
`goal`, a `verify` plan, or a hidden `execute` flag. `task_execute` remains an
explicit internal operation for an existing task. Neither is the desktop's
submission contract.

## Submit request

```rust
struct MissionSubmit {
    request_id: RequestId,
    idempotency_key: IdempotencyKey,
    goal: NonEmptyText,
    workspace_id: WorkspaceId,
    requested_verification: Option<VerificationPlan>,
}
```

The authenticated desktop/host context supplies the user identity and is not
model-controlled. The runtime resolves `workspace_id` to its durable canonical
root. It must reject an unknown, unavailable, or mismatched workspace; it must
not substitute the process working directory or a fallback root.

## Accepted response

```rust
struct MissionAccepted {
    mission_id: MissionId,
    session_id: SessionId,
    task_id: TaskId,
    operation_id: OperationId,
    state: MissionState, // Accepted, Queued, Running, WaitingApproval, ...
}
```

Acceptance means the mission and execution operation have been durably
accepted for processing. It does not mean a worker has claimed the operation
or that the goal has completed. The desktop displays the returned operation
and follows its state through `mission_get` or the supported event stream.

## Atomicity and retry behavior

Creating a task and accepting its execution form one logical atomic operation.
Persist the task, operation, and dispatchable queue/outbox record before
returning `MissionAccepted`. A worker spawn failure after durable acceptance is
a recoverable queued operation, not a successful task with no operation. If
acceptance cannot be persisted, return an explicit error and do not report a
running mission.

Repeating a request with the same idempotency key and same canonical request
returns the original mission/operation identifiers. Reusing that key with a
different request returns an idempotency conflict. A transport timeout is
therefore safe for the desktop to retry without creating a second mission.

## Rejections

Errors are structured and stable across named-pipe transport:

```text
INVALID_GOAL
WORKSPACE_UNRESOLVED
WORKSPACE_MISMATCH
MISSION_REJECTED
IDEMPOTENCY_CONFLICT
MISSION_NOT_FOUND
MISSION_NOT_CANCELLABLE
```

Each rejection includes a safe user-facing message and a correlation/request
identifier. It must not expose secret values or internal database details.

## State and ownership

Runtime owns authoritative state transitions and durable identifiers. Desktop
owns only presentation and user intent. The agent cannot create missions,
claim operations, or declare successful completion on its own. Completion is
reported only after the runtime's verification and terminal-delivery
commitment have succeeded; an unverified outcome is explicit.

## P01 implementation status

The desktop routes every submission through `mission_submit`; `task_create` is
lifecycle only and the hidden `execute` flag is gone. Acceptance persists the
task, turn and dispatchable queue row before `MissionAccepted` returns, and a
worker claims the operation through the durable queue. The acceptance view is:

```rust
struct MissionAccepted {
    session_id: SessionId,
    task_id: TaskId,        // protocol-v1 alias for session_id
    operation_id: OperationId,
    state: MissionState,    // QUEUED at acceptance
}
```

Evidence: `tests/system/p01_mission_contract.rs` (create/execute split,
idempotent submit, and a bare goal over the real named pipe) and
`tests/system/p01_desktop_mission.rs` (the real app core submits a bare goal and
a worker claims and executes it). See the [P00 baseline](desktop-runtime.md).


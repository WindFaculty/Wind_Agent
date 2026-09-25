# Event Model

Event envelope: [schemas/event-envelope.schema.json](../schemas/event-envelope.schema.json)
— dotted lowercase, `schema_version = 1`, `sequence` đơn điệu theo session, append
only, không secret. Ràng buộc đầy đủ: [events.md](contracts/events.md).

Catalog dưới đây là các `kind` mà code **thực sự phát** (đối chiếu từ
`SessionCommand::event_kind` trong
`agent/session/wind-session/src/domain/state.rs` và từ lời gọi `EventSpec::new`
/`event(...)` trong các capability). Danh mục không đóng: capability mới thêm
`kind` mới phải cập nhật file này.

## 1. Session (`wind-session`)

```text
session.created
session.started
session.resumed
session.paused
session.completed
session.cancelled
session.forked
session.archived
session.failed
```

Command ↔ event là 1:1 (`session.start` → `session.started`, …). `Fork` tạo session
mới ở `CREATED` và không mutate session nguồn. `Archive` chỉ đóng dấu
`archived_at`, không đổi state.

## 2. Turn, task, agent (`wind-agent`)

```text
turn.created
turn.resumed
turn.completed
turn.cancelled
turn.failed
turn.phase.changed

task.created
task.retry

agent.created
```

Turn state (`agent/wind-agent/src/domain/state.rs`):
`CREATED | RUNNING | COMPLETED | CANCELLED | FAILED`.
Execution phase: `WAITING_MODEL | WAITING_TOOL | WAITING_APPROVAL | VERIFYING |
PAUSED | RECOVERY_HOLD`.

## 3. Model request (`wind-router`, `wind-adapters`)

```text
model.request.started
model.request.dispatched
model.response.completed
model.request.failed
model.request.cancelled
model.request.interrupted
```

## 4. Tool ledger (`wind-adapters`, `wind-tooling`)

```text
tool.call.normalized
tool.call.rejected
tool.operation.dispatching
tool.operation.denied
tool.operation.finished
tool.operation.outcome_unknown
tool.effect_unknown
```

Operation state: `CREATED | VALIDATED | AUTHORIZED | WAITING_APPROVAL |
DISPATCHING | DISPATCHED | SUCCEEDED | FAILED | DENIED | CANCELLED |
OUTCOME_UNKNOWN`.

## 5. Approval, verification, artifact, recovery, workspace

```text
approval.requested
approval.decided
approval.consumed
approval.expired

verification.state

artifact.created
artifact.finalized
artifact.scan.completed

recovery.started
recovery.completed
recovery.integrity_warning

workspace.path_escape
```

## 6. Intelligence, provider health, control plane

```text
intelligence.open_failed
intelligence.refresh_failed

provider.circuit.open
provider.circuit.half_open
provider.circuit.half_open_failed
provider.circuit.closed
provider.cooldown.started
provider.cooldown.ended
provider.health.degraded
provider.health.store_error
provider.health.store_unavailable
provider.rate_limit
provider.retry.scheduled
provider.request.failed
provider.worker_detached

control.execution.started
control.execution.waiting_approval
control.execution.cancelled
control.execution.cancel_requested
control.execution.reconciled
control.execution.recovery_quarantined
control.execution.finished
control.execution.terminal_fenced
control.execution.claim_failed
control.execution.spawn_failed
control.execution.heartbeat_failed
control.execution.heartbeat_panicked
control.execution.terminal_commit_failed
control.execution.waiting_approval_commit_failed
control.execution.waiting_approval_fenced
control.recovery.failed

router.route.selected
router.route.skipped
router.routes_exhausted
router.budget_exhausted
router.listening
router.retention_pruned
router.store_error
router.sse_store_error
router.policy_cleanup_failed
router.recovery_activation_failed
router.abandoned_worker_failed
router.runner_failed
```

## 7. Capture, integration, session/agent state change

```text
capture.start
capture.pause
capture.resume
capture.stop
capture.status
capture.control
capture.marker

integration.plugin.launch
desktop.action

session.state
turn.state
task.state
agent.state
agent.context_strategy
turn.execution_phase
verification.state
session.mode
```

Các `*.state` / `*.mode` / `*.phase` là event **transient** phát khi projection đổi;
chúng không phải append-only authority state. `migrations/sqlite/0001_initial.sql`
lưu `events.durability` (`durable` | `transient`) cạnh payload.

## 8. Quy tắc bất biến

1. Authority state + durable event + command receipt commit **cùng một
   transaction** (ADR-003); publish chỉ sau commit.
2. `sequence` đơn điệu theo `session_id`, unique `(session_id, sequence)`
   (`migrations/sqlite/0001_initial.sql`).
3. Transition không hợp lệ **không** sinh event; lỗi trả về giữ nguyên state
   (`INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, `SESSION_TERMINAL`,
   `TASK_ALREADY_CLAIMED`, `APPROVAL_EXPIRED`, `APPROVAL_MISMATCH`,
   `PRECONDITION_MISMATCH`, `EFFECT_UNKNOWN_REQUIRES_RECONCILE`).
4. Event không chứa secret; payload theo schema, field lạ bị từ chối.
5. `correlation_id` / `causation_id` nối command → event → attempt.

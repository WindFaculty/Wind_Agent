# State machines v1

Trạng thái: chốt ở G00-03. **Nguồn chuẩn đầy đủ: [lifecycle-contracts](../architecture/lifecycle-contracts.md)** (mọi sửa đổi phải cập nhật file đó + ADR-002 trước khi implement). Tài liệu này tóm tắt theo cấu trúc G00-03 §6.6; khi khác biệt, lifecycle-contracts thắng.

Mỗi transition trong nguồn chuẩn xác định: `FROM → COMMAND/TRIGGER → GUARD → TO → EVENT → SIDE EFFECT → ERROR`.

## 1. Session

States: `CREATED`, `ACTIVE`, `PAUSED`, `COMPLETED`, `CANCELLED`, `FAILED` (+ `archived_at`).

| FROM | COMMAND | GUARD | TO | EVENT | SIDE EFFECT | ERROR |
|---|---|---|---|---|---|---|
| — | `session.create` | principal + workspace resolve | CREATED | `session.created` | tạo workspace context | `PATH_OUTSIDE_WORKSPACE` |
| CREATED | `session.start` | có resolved context | ACTIVE | `session.started` | — | `INVALID_TRANSITION` |
| ACTIVE | `session.pause` | không có approval treo | PAUSED | `session.paused` | — | `INVALID_TRANSITION` |
| PAUSED | `session.resume` | recovery check xong | ACTIVE | `session.resumed` | reconcile attempt UNKNOWN | `EFFECT_UNKNOWN_REQUIRES_RECONCILE` |
| ACTIVE | `session.complete` | không còn turn/task chưa terminal | COMPLETED | `session.completed` | — | `INVALID_TRANSITION` |
| ACTIVE/PAUSED | `session.cancel` | — | CANCELLED | `session.cancelled` | dừng run/tool thuộc session | — |
| non-terminal | lỗi không phục hồi | ghi lý do | FAILED | `session.failed` | cleanup | `INTERNAL` |
| terminal | `session.archive` | — | (không đổi) | `session.archived` | set `archived_at` | — |
| terminal | `session.fork` | — | session mới CREATED | `session.forked` | lineage mới | — |

Terminal không mở lại; session hoàn thành một turn không tự COMPLETED.

## 2. Turn

States: `CREATED`, `RUNNING`, `COMPLETED`, `CANCELLED`, `FAILED`; `execution_phase`: `WAITING_MODEL`, `WAITING_TOOL`, `WAITING_APPROVAL`, `VERIFYING`, `PAUSED`, `RECOVERY_HOLD`.

| FROM | COMMAND/TRIGGER | GUARD | TO | EVENT | SIDE EFFECT | ERROR |
|---|---|---|---|---|---|---|
| — | `turn.submit` | session ACTIVE; không có turn non-terminal (MVP) | CREATED | `turn.created` | — | `TURN_ALREADY_ACTIVE` |
| CREATED | worker start | agent READY | RUNNING/WAITING_MODEL | `turn.started` | gọi model | — |
| RUNNING | tool call | parse/validate đủ | WAITING_TOOL→WAITING_MODEL | `tool.call.*` | dispatch sau commit | `INVALID_COMMAND` |
| RUNNING | approval cần | policy ASK | WAITING_APPROVAL | `approval.requested` | — | — |
| RUNNING | candidate xong | — | VERIFYING | `verification.started` | deterministic checks | — |
| VERIFYING | PASS | task đạt điều kiện | COMPLETED | `turn.completed` | commit turn | — |
| VERIFYING | REPAIR | còn budget | RUNNING | `recovery.retry` | repair | — |
| VERIFYING | FAIL | hết budget | FAILED | `turn.failed` | — | `INTERNAL` |
| RUNNING | `turn.cancel` | — | CANCELLED | `turn.cancelled` | dừng model/tool thuộc turn | `CANCELLED` |
| RUNNING | crash detected | attempt UNKNOWN | RUNNING/RECOVERY_HOLD | `recovery.started` | reconcile | `EFFECT_UNKNOWN_REQUIRES_RECONCILE` |

## 3. Task

States: `PENDING`, `QUEUED`, `CLAIMED`, `RUNNING`, `BLOCKED`, `READY`, `WAITING_APPROVAL`, `WAITING_CHILDREN`, `VERIFYING`, `PAUSED`, `RETRY_PENDING`, `COMPLETED`, `FAILED`, `CANCELLED` — 14 state, khớp `TaskState` (`agent/wind-agent/src/domain/state.rs:44-62`).

MVP chạy đơn nhưng vẫn dùng claim/attempt rõ ràng. Bảng đầy đủ: [lifecycle-contracts §4](../architecture/lifecycle-contracts.md). Bất biến:

- `COMPLETED` chỉ từ `VERIFYING` + verdict PASS; không từ `RUNNING` trực tiếp (invariant 58).
- Claim khi đã CLAIMED bởi attempt khác → `TASK_ALREADY_CLAIMED` (fencing, G07).
- Cancel propagate từ session/turn.

## 4. TaskAttempt và AgentRun

- `TaskAttemptId` (protocol-v1: `AttemptId`): một lần claim/execution của task; attempt mới cho mỗi retry; chỉ một attempt hợp lệ giữ lease tại một thời điểm (G07 fencing).
- `AgentRunId` (protocol-v1: `RunId`): một lần agent được chạy trong turn; agent state machine dưới đây là trạng thái actor, run là lần thực thi cụ thể trong turn.
- Cả hai không mở lại sau terminal; recovery tạo attempt/run mới hoặc chuyển RECOVERING theo policy.

| Entity | FROM | COMMAND/TRIGGER | GUARD | TO | EVENT | SIDE EFFECT | ERROR |
|---|---|---|---|---|---|---|---|
| TaskAttempt | — | claim task | lease trống/fencing hợp lệ | ACTIVE | `task.claimed` | ghi attempt + lease | `TASK_ALREADY_CLAIMED` |
| TaskAttempt | ACTIVE | executor xong | — | SUCCEEDED | `task.updated` | ghi result/effect | — |
| TaskAttempt | ACTIVE | lỗi/retry | còn budget | FAILED | `task.retrying` | tạo attempt mới khi retry | `ToolError` |
| TaskAttempt | ACTIVE | cancel | propagation | CANCELLED | `task.cancelled` | dừng executor | `CANCELLED` |
| AgentRun | — | turn bắt đầu run | agent READY | RUNNING | `agent.started` | gọi model/tool theo loop | — |
| AgentRun | RUNNING | hoàn tất/turn commit | verification đạt (nếu có task) | COMPLETED | `agent.completed` | ghi usage/verdict | — |
| AgentRun | RUNNING | lỗi không phục hồi | hết budget | FAILED | `agent.failed` | ghi lý do | `INTERNAL`/`ProviderError` |
| AgentRun | RUNNING | crash/recover | lease check | RECOVERING→RUNNING/FAILED | `recovery.*` | reconcile attempt UNKNOWN | `EFFECT_UNKNOWN_REQUIRES_RECONCILE` |
| AgentRun | RUNNING | cancel | propagation cha→con (trừ detached) | CANCELLED | `agent.cancelled` | dừng run/tool | `CANCELLED` |

## 5. Agent

States: `CREATED`, `READY`, `RUNNING`, `WAITING_MODEL`, `WAITING_TOOL`, `WAITING_APPROVAL`, `WAITING_CHILD`, `WAITING_INTELLIGENCE`, `PAUSED`, `RECOVERING`, `COMPLETED`, `CANCELLED`, `FAILED`.

Bảng đầy đủ: [lifecycle-contracts §5](../architecture/lifecycle-contracts.md). Python failure khi `WAITING_INTELLIGENCE` → `RECOVERING` → fallback deterministic (invariants 42/100); stale response bị bỏ theo generation/request ID.

## 6. ToolOperation / ToolAttempt

Nguồn chuẩn: `runtime/execution/wind-tooling/src/lifecycle/tool_state.rs`.

`tool_operations`: `CREATED`, `VALIDATED`, `AUTHORIZED`, `WAITING_APPROVAL`,
`DISPATCHING`, `DISPATCHED`, `SUCCEEDED`, `FAILED`, `DENIED`, `CANCELLED`,
`OUTCOME_UNKNOWN`. Terminal = `SUCCEEDED|FAILED|DENIED|CANCELLED`; `OUTCOME_UNKNOWN`
**không** terminal và là trạng thái duy nhất có thể đã tạo side effect
(`may_have_side_effect` = `DISPATCHING|DISPATCHED|OUTCOME_UNKNOWN`).
`tool_attempts`: `PREPARED`, `DISPATCHING`, `RUNNING`, `EXITED`, `KILLED`, `FAILED`,
`OUTCOME_UNKNOWN`. `effect_status`: `COMMITTED`, `NOT_APPLIED`, `UNKNOWN` — đúng 3
giá trị của `EffectStatus` (`runtime/execution/wind-tooling/src/domain/tool_result.rs:19-23`),
sinh ra bởi `execution/normalize_result.rs:71-73` (`COMMITTED` / `NOT_APPLIED` / `UNKNOWN`).
Không có `NONE` hay `PARTIAL`: một tool chưa chạy thì attempt chưa tồn tại, và kết quả
từng phần không được ghi thành trạng thái riêng.

| FROM | COMMAND/TRIGGER | GUARD | TO | EVENT | SIDE EFFECT | ERROR |
|---|---|---|---|---|---|---|
| — | model tool call | call ID canonical | CREATED | `tool.call.requested` | — | — |
| CREATED | validate | tool tồn tại + args hợp lệ | VALIDATED | `tool.call.validated` | — | `INVALID_COMMAND` |
| VALIDATED | policy | allow/ask/deny | WAITING_APPROVAL/AUTHORIZED/DENIED | `tool.call.*` | — | `POLICY_DENIED` |
| WAITING_APPROVAL | grant | decision khớp operation hash | AUTHORIZED | `approval.granted` | — | `APPROVAL_MISMATCH` |
| WAITING_APPROVAL | deny/expire | — | DENIED | `approval.denied/expired` | **không gọi executor** | `APPROVAL_DENIED`/`APPROVAL_EXPIRED` |
| AUTHORIZED | persist operation | ghi operation trước dispatch | DISPATCHING | `tool.call.started` | ghi attempt PREPARED | `STORAGE_ERROR` |
| DISPATCHING | persist attempt | ghi attempt trước side effect | DISPATCHING | — | attempt `DISPATCHING` | `STORAGE_ERROR` |
| DISPATCHING | executor nhận | sandbox profile resolve | DISPATCHED (attempt `RUNNING`) | `tool.call.started` | process/job object | `SANDBOX_UNAVAILABLE` |
| DISPATCHED | kết quả rõ | — | SUCCEEDED/FAILED (attempt `EXITED`/`FAILED`) | `tool.call.completed/failed` | ghi `effect_status` | `ToolError` |
| DISPATCHING/DISPATCHED | cancel/timeout | — | CANCELLED (attempt `KILLED`) | `tool.call.failed` | `TerminateJobObject` | `CANCELLED` |
| DISPATCHING/DISPATCHED | crash | — | OUTCOME_UNKNOWN | `recovery.started` | `effect_status=UNKNOWN` tới reconcile | `EFFECT_UNKNOWN_REQUIRES_RECONCILE` |

Điều kiện bắt buộc: không `RUNNING` nếu chưa ghi attempt DISPATCHING; deny/expire không bao giờ tới executor; UNKNOWN không tự retry trừ khi idempotent (ADR-007).

## 7. Invalid transitions và error codes

`INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, `SESSION_TERMINAL`, `TASK_ALREADY_CLAIMED`, `APPROVAL_EXPIRED`, `APPROVAL_MISMATCH`, `PRECONDITION_MISMATCH`, `EFFECT_UNKNOWN_REQUIRES_RECONCILE`.

Test T01 xác nhận valid allowed / invalid rejected / terminal immutable trên subset session+turn+tool: [evidence/g00/contracts/run.json](../../evidence/g00/contracts/run.json).

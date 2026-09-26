# Lifecycle Contracts v2

Trạng thái: chốt ở G00 (G00-03). Đây là nguồn duy nhất cho transition table của session/turn/task/agent/tool attempt. Thay đổi phải cập nhật file này + ADR-002 trước khi implement.

Nguồn: [turn execution](../02-turn-execution.md), [agent/task model](../03-agent-and-task-model.md), [event model](../05-event-model.md), [recovery](../10-recovery-model.md), [ADR-002](../adr/ADR-002-session-turn-task-agent-lifecycle.md), [ADR-003](../adr/ADR-003-state-event-idempotency.md).

## 1. Quy ước

- ID opaque: `SessionId`, `TurnId`, `TaskId`, `AgentId`, `WorkspaceId`, `ToolCallId`, `ArtifactId`, `EventId`, `CommandId`, `RunId`, `AttemptId`, `OperationId`. Không suy ra quyền từ định dạng ID.
- Thời gian lưu/hiển thị UTC; deadline in-process dùng clock đo elapsed (không tin thời gian model/client gửi).
- Mỗi transition hợp lệ ghi durable event **cùng transaction** với mutation state (ADR-003).
- Mọi command đi qua `CommandEnvelope` (xem [protocol-v1](protocol-v1.md)); state version kiểm bằng `expected_version` khi cần.
- Terminal state không mở lại; sai transition trả `INVALID_TRANSITION`.

## 2. Session

State: `CREATED`, `ACTIVE`, `PAUSED`, `COMPLETED`, `CANCELLED`, `FAILED`. Thuộc tính riêng: `archived_at`.

| Từ | Trigger/command | Đến | Điều kiện | Event |
|---|---|---|---|---|
| — | `session.create` | CREATED | principal + workspace resolve thành công | `session.created` |
| CREATED | `session.start` | ACTIVE | có resolved workspace context | `session.started` |
| ACTIVE | `session.pause` | PAUSED | không có turn ở trạng thái nguy hiểm (WAITING_APPROVAL chưa xử lý phải chốt trước) | `session.paused` |
| PAUSED | `session.resume` | ACTIVE | recovery check xong | `session.resumed` |
| ACTIVE | `session.complete` | COMPLETED | không còn turn/task chưa terminal | `session.completed` |
| ACTIVE/PAUSED | `session.cancel` | CANCELLED | dừng toàn bộ run/tool thuộc session | `session.cancelled` |
| bất kỳ non-terminal | lỗi không phục hồi | FAILED | đã ghi lý do + recovery event | `session.failed` |
| COMPLETED/CANCELLED/FAILED | `session.archive` | (không đổi state) | chỉ set `archived_at`; không xóa DB/artifact | `session.archived` (audit) |
| terminal | `session.fork` | session mới `CREATED` | lineage mới; không tái thực thi tool cũ | `session.forked` |

Invalid: `session.start` từ ACTIVE; `session.resume` từ terminal; `session.complete` khi còn turn RUNNING; mở lại session terminal. Session hoàn thành một turn **không** tự chuyển COMPLETED.

## 3. Turn

State: `CREATED`, `RUNNING`, `COMPLETED`, `CANCELLED`, `FAILED`. `execution_phase`: `WAITING_MODEL`, `WAITING_TOOL`, `WAITING_APPROVAL`, `VERIFYING`, `PAUSED`, `RECOVERY_HOLD`.

| Từ | Trigger | Đến | Điều kiện | Event |
|---|---|---|---|---|
| — | `turn.submit` | CREATED | session ACTIVE; **không có turn non-terminal khác** (MVP) | `turn.created` |
| CREATED | worker bắt đầu | RUNNING (`WAITING_MODEL`) | agent READY | `turn.started` |
| RUNNING | model stream commit | RUNNING (`WAITING_TOOL`) khi có tool call; hoặc về `WAITING_MODEL` sau tool | — | `model.request.started/completed`, `tool.call.*` |
| RUNNING | approval cần | RUNNING (`WAITING_APPROVAL`) | approval.requested | `approval.requested` |
| RUNNING | candidate complete | RUNNING (`VERIFYING`) | có verdict flow | `verification.started` |
| VERIFYING | verdict PASS | COMPLETED | task (nếu có) đạt điều kiện; commit turn | `turn.completed` |
| VERIFYING | verdict REPAIR | RUNNING (`WAITING_MODEL`) | còn repair budget | `recovery.retry` |
| VERIFYING | verdict FAIL | FAILED | hết budget hoặc lỗi không phục hồi | `turn.failed` |
| RUNNING | `turn.cancel` | CANCELLED | dừng model/tool thuộc turn; session vẫn dùng được | `turn.cancelled` |
| RUNNING | crash phát hiện khi recovery | RUNNING (`RECOVERY_HOLD`) | attempt UNKNOWN cần reconcile | `recovery.started` |

Invalid: submit khi có turn non-terminal (trả `TURN_ALREADY_ACTIVE` — MVP conflict, không xếp hàng ngầm); complete turn chưa VERIFYING; resume turn terminal.

## 4. Task

State: `PENDING`, `QUEUED`, `CLAIMED`, `RUNNING`, `BLOCKED`, `READY`, `WAITING_APPROVAL`, `WAITING_CHILDREN`, `VERIFYING`, `PAUSED`, `RETRY_PENDING`, `COMPLETED`, `FAILED`, `CANCELLED` — 14 state, khớp `TaskState` (`agent/wind-agent/src/domain/state.rs:44-62`).

MVP chạy đơn nhưng vẫn dùng claim/attempt rõ ràng.

| Từ | Trigger | Đến | Điều kiện | Event |
|---|---|---|---|---|
| — | task tạo | PENDING | thuộc turn/session | `task.created` |
| PENDING | scheduler/ready | QUEUED | dependency thỏa | `task.queued` |
| QUEUED | claim | CLAIMED | lease/attempt mới | `task.claimed` |
| CLAIMED | bắt đầu | RUNNING | agent sẵn sàng | `task.started` |
| RUNNING | thiếu phụ thuộc | BLOCKED | ghi lý do | `task.blocked` |
| BLOCKED | phụ thuộc xong | READY | — | `task.updated` |
| READY | chạy tiếp | RUNNING | — | `task.updated` |
| RUNNING | cần duyệt | WAITING_APPROVAL | approval gắn operation | `approval.requested` |
| WAITING_APPROVAL | grant/deny/expire | RUNNING/FAILED | deny/expire → FAILED hoặc repair | `approval.*` |
| RUNNING | delegation | WAITING_CHILDREN | chỉ G07 | `agent.spawned` |
| WAITING_CHILDREN | child xong | RUNNING | — | `agent.completed` |
| RUNNING | candidate xong | VERIFYING | deterministic checks trước | `verification.started` |
| VERIFYING | PASS | COMPLETED | **bắt buộc**; evidence lưu | `verification.passed`, `task.completed` |
| VERIFYING | REPAIR | RUNNING | còn budget | `verification.failed`, `recovery.retry` |
| RUNNING | retryable failure | RETRY_PENDING | còn budget | `task.retrying` |
| RETRY_PENDING | queue lại | QUEUED | — | `task.queued` |
| bất kỳ non-terminal | hết budget/lỗi | FAILED | evidence + reason | `task.failed` |
| bất kỳ non-terminal | cancel | CANCELLED | propagation từ session/turn | `task.cancelled` |

Invalid: COMPLETED trực tiếp từ RUNNING; COMPLETED khi verification chưa PASS; claim khi đã CLAIMED bởi attempt khác (fencing sai).

## 5. Agent

State: `CREATED`, `READY`, `RUNNING`, `WAITING_MODEL`, `WAITING_TOOL`, `WAITING_APPROVAL`, `WAITING_CHILD`, `WAITING_INTELLIGENCE`, `PAUSED`, `RECOVERING`, `COMPLETED`, `CANCELLED`, `FAILED`.

| Từ | Trigger | Đến | Điều kiện | Event |
|---|---|---|---|---|
| — | `agent.create` | CREATED | thuộc đúng một session | `agent.created` |
| CREATED | init xong | READY | workspace context + budget | `agent.started` |
| READY | turn bắt đầu | RUNNING | — | `agent.started` |
| RUNNING | gọi model | WAITING_MODEL | stream | `model.request.started` |
| RUNNING | gọi tool | WAITING_TOOL | sau commit | `tool.call.started` |
| RUNNING | cần duyệt | WAITING_APPROVAL | — | `approval.requested` |
| RUNNING | gọi Python | WAITING_INTELLIGENCE | IPC bounded | `intelligence.requested` |
| RUNNING | spawn child (G07) | WAITING_CHILD | delegation giảm quyền | `agent.spawned` |
| WAITING_* | xong/lỗi | RUNNING hoặc RECOVERING | stale response bị bỏ theo generation | `agent.resumed`, `intelligence.*` |
| RUNNING | pause | PAUSED | — | `agent.waiting` |
| PAUSED | resume | RUNNING | recovery check | `agent.resumed` |
| RUNNING | crash/recover | RECOVERING | lease check | `recovery.started` |
| RECOVERING | thành công | RUNNING | — | `recovery.completed` |
| RECOVERING | thất bại | FAILED | — | `recovery.failed` |
| bất kỳ | hoàn tất | COMPLETED | turn commit | `agent.completed` |
| bất kỳ non-terminal | cancel | CANCELLED | propagation | `agent.cancelled` |
| bất kỳ non-terminal | lỗi | FAILED | — | `agent.failed` |

Python failure khi WAITING_INTELLIGENCE → RECOVERING → fallback deterministic (invariant 42/100).

## 6. Tool operation và attempt

Nguồn chuẩn: `runtime/execution/wind-tooling/src/lifecycle/tool_state.rs` — bảng
dưới phải khớp `ToolOperationState`/`ToolAttemptState`.

`tool_operations`: `CREATED`, `VALIDATED`, `AUTHORIZED`, `WAITING_APPROVAL`, `DISPATCHING`, `DISPATCHED`, `SUCCEEDED`, `FAILED`, `DENIED`, `CANCELLED`, `OUTCOME_UNKNOWN`.

`tool_attempts` (mỗi lần thực thi): `PREPARED`, `DISPATCHING`, `RUNNING`, `EXITED`, `KILLED`, `FAILED`, `OUTCOME_UNKNOWN`. `effect_status`: `NONE`, `COMMITTED`, `PARTIAL`, `UNKNOWN`.

| Từ | Trigger | Đến | Điều kiện | Event |
|---|---|---|---|---|
| — | model tool call | CREATED | call ID canonical | `tool.call.requested` |
| CREATED | schema pass | VALIDATED | tool tồn tại + args hợp lệ | `tool.call.validated` |
| VALIDATED | policy | WAITING_APPROVAL hoặc AUTHORIZED/DENIED | allow/ask/deny | `tool.call.*` |
| WAITING_APPROVAL | grant | AUTHORIZED | decision version khớp operation hash | `approval.granted` |
| WAITING_APPROVAL | deny/expire | DENIED | — | `approval.denied/expired` |
| AUTHORIZED | persist attempt PREPARED | DISPATCHING | ghi operation + attempt trước dispatch | `tool.call.started` |
| DISPATCHING | executor nhận | DISPATCHED (attempt `RUNNING`) | sandbox profile resolve | `tool.call.started` |
| DISPATCHED | kết quả rõ | SUCCEEDED/FAILED (attempt `EXITED`/`FAILED`) | effect_status ghi kèm | `tool.call.completed/failed` |
| DISPATCHING/DISPATCHED | cancel/timeout | CANCELLED (attempt `KILLED`) | TerminateJobObject | `tool.call.failed` + `effect_status` |
| DISPATCHING/DISPATCHED | crash | OUTCOME_UNKNOWN | `effect_status=UNKNOWN` tới reconcile | `recovery.started` |

Điều kiện bắt buộc: không sang `DISPATCHED` nếu chưa ghi attempt `DISPATCHING`;
DENY/deny/expire không bao giờ tới executor; effect `UNKNOWN` không tự retry trừ
khi idempotent (ADR-007). `OUTCOME_UNKNOWN` không terminal và là trạng thái duy
nhất `may_have_side_effect` còn mở.

## 7. Quy tắc liên entity (viết thành test)

1. Một session chỉ có một turn chưa terminal ở MVP; submit mới trả `TURN_ALREADY_ACTIVE`.
2. Cùng idempotency scope/key + payload khác → `IDEMPOTENCY_PAYLOAD_MISMATCH`; key không dùng xuyên principal/workspace.
3. Event sequence tăng theo session, replay chỉ đọc dữ liệu, không gọi executor.
4. Sau crash, in-flight model/tool không mặc nhiên là chưa chạy; thiếu receipt không chứng minh side effect chưa xảy ra.
5. Authority snapshot immutable; quyền hiện hành bị thu hồi → dừng dispatch (không dùng snapshot cũ để lách).
6. Final output của model là candidate; chat-only vẫn kiểm completeness/protocol trước khi turn COMPLETED.
7. Cancel propagation cha → con (trừ detached được khai báo); session cancel dừng process tree sở hữu.
8. Archive không xóa DB/artifact; chỉ session đã dừng an toàn.
9. Resume không mở lại terminal; turn RECOVERY_HOLD xử lý UNKNOWN trước khi chạy tiếp.

## 7.1. Control execution (protocol v2)

Control `task.execute` là một lệnh **chấp nhận công việc**, không phải một lời hứa rằng
công việc đã hoàn tất. Receipt đồng bộ trả `session_id`, `turn_id`, `operation_id`, và
`execution_state=QUEUED`. Kết quả được đọc bằng `execution.get`.

State của control execution: `QUEUED`, `RUNNING`, `CANCEL_REQUESTED`, `COMPLETED`,
`FAILED`, `CANCELLED`, `NEEDS_RECONCILIATION`.

| Từ | Trigger | Đến | Quy tắc |
|---|---|---|---|
| — | accept | QUEUED | `turn.submit`, command idempotency receipt, và queue row commit cùng transaction |
| QUEUED | worker claim | RUNNING | compare-and-swap; tăng `claim_generation`; một claimant thắng |
| RUNNING | heartbeat | RUNNING | chỉ owner generation hiện hành được gia hạn lease |
| RUNNING | verifier PASS | COMPLETED | result + verifier evidence commit có fencing token |
| RUNNING | verifier/error | FAILED | không phát delivery COMPLETED |
| RUNNING | host restart/lease ambiguity | NEEDS_RECONCILIATION | không tự claim/replay vì worker hoặc side effect cũ có thể còn tồn tại |

`claim_generation` fence mọi heartbeat và terminal write. Lease hết hạn không đủ chứng
minh mutator cũ đã dừng, vì vậy implementation không takeover một row `RUNNING`.
`QUEUED` có thể resume sau restart; `RUNNING`/`CANCEL_REQUESTED` chuyển sang
`NEEDS_RECONCILIATION` và cần bằng chứng/tool-ledger reconciliation trước khi chạy lại.

Session và execution là hai lifecycle độc lập: execution/turn terminal không tự đóng
session. `task.complete` (protocol compatibility name) thực hiện explicit session close;
sau khi session terminal, submit mới bị từ chối. Trong protocol v2, `session_id` và
`session_state` là field authoritative; `task_id`/`state` chỉ là alias tương thích v1,
không khẳng định rằng domain task record đã được tạo.

## 8. Event catalog

Nguồn đầy đủ: [event model](../05-event-model.md). Phân loại cho MVP:

- **Durable (bắt buộc)**: `session.*`, `turn.created/started/completed/failed/cancelled`, `task.created/queued/claimed/started/completed/failed/cancelled`, `agent.created/started/completed/failed/cancelled`, `plan.validated/rejected`, `approval.*`, `tool.call.requested/validated/approval_required/completed/failed`, `verification.*`, `artifact.created/finalized`, `recovery.*`, `intelligence.restarted/crashed`.
- **Transient/batch được phép**: `model.token.received` (có thể batch), `model.stream.started` (có thể suy ra), progress trung gian.
- **Bắt buộc có trước commit turn**: model request/usage cuối, tool result/effect status, verification verdict.

## 9. Invalid transition — error codes

`INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, `SESSION_TERMINAL`, `TASK_ALREADY_CLAIMED`, `APPROVAL_EXPIRED`, `APPROVAL_MISMATCH`, `PRECONDITION_MISMATCH`, `EFFECT_UNKNOWN_REQUIRES_RECONCILE`.

## 10. Tham chiếu chéo

- Envelope/command/error: [protocol-v1](protocol-v1.md).
- Policy/approval/tool pipeline: [ADR-007](../adr/ADR-007-tool-execution-and-side-effects.md).
- Storage transaction: [ADR-003](../adr/ADR-003-state-event-idempotency.md), [ADR-004](../adr/ADR-004-sqlite-durability-and-writer.md).
- Recovery/UNKNOWN: [recovery model](../10-recovery-model.md).

# Protocol v1 — DTO, envelope, version, error, idempotency

Trạng thái: chốt ở G00 (G00-03). Hợp đồng sở hữu bởi `core/protocol/wind-protocol`; ID/error primitive thuộc `core/kernel/wind-kernel`; Python và client dùng schema sinh ra từ đây (invariants 86, 87, 95, 96).

Nguồn: [lifecycle contracts](lifecycle-contracts.md), [ADR-003](../adr/ADR-003-state-event-idempotency.md), [ADR-008](../adr/ADR-008-stream-commitment-and-budget.md), [ADR-009](../adr/ADR-009-rust-python-protocol.md).

## 1. Nguyên tắc

1. ID opaque, không suy ra quyền từ định dạng; ID do model/client gửi không phải authority ID.
2. Mọi command/event có `schema_version` (bắt đầu = 1).
3. Thời gian lưu UTC ISO-8601 `Z`; deadline in-process đo bằng elapsed, không nhận thời gian do model/client gửi để cấp quyền.
4. Không có credential trong bất kỳ DTO/event nào; secret chỉ tồn tại ở secret store (`infrastructure/adapters/wind-adapters/src/secrets`).
5. Provider-specific field bị cấm passthrough mặc định (invariant 27); chỉ field đã schema hóa.
6. Field lạ trong DTO: từ chối khi validate (strict) trừ khi có cờ `extensions` được định nghĩa.

## 2. Typed IDs

| ID | Owner | Ghi chú |
|---|---|---|
| `SessionId` | session runtime | |
| `TurnId` | session runtime | |
| `TaskId` | task runtime | |
| `AgentId` | orchestrator/agent runtime | |
| `WorkspaceId`, `RepositoryId`, `PrincipalId` | workspace resolver | |
| `ToolCallId` | tool runtime | do Rust tạo khi chuẩn hóa |
| `RunId`, `AttemptId`, `OperationId` | tool runtime | ledger |
| `ArtifactId` | artifact store | |
| `EventId` | event runtime | |
| `CommandId` | command runtime | |
| `RequestId` | IPC | JSON-RPC id |

Định dạng gợi ý (không phải quyền): UUIDv7 hoặc `<prefix>_<ULID>`; ví dụ `ses_01J...`, `trn_01J...`. Thay đổi định dạng không được đổi ngữ nghĩa.

## 3. CommandEnvelope

```json
{
  "command_id": "cmd_01J8Z5C9K2",
  "kind": "turn.submit",
  "schema_version": 1,
  "correlation_id": "corr_01J8Z5C9K2",
  "causation_id": null,
  "idempotency_key": "idem_9f2a...",
  "expected_version": 12,
  "principal": { "principal_id": "prn_dev", "kind": "local_user" },
  "payload": { "session_id": "ses_01J...", "input": { "kind": "text", "text": "fix failing test" } }
}
```

| Field | Bắt buộc | Ngữ nghĩa |
|---|---|---|
| `command_id` | có | ID command, duy nhất theo principal |
| `kind` | có | ví dụ `session.create`, `turn.submit`, `turn.cancel`, `approval.decide`, `session.resume` |
| `schema_version` | có | version của payload/command contract |
| `correlation_id` | có | xuyên suốt chuỗi xử lý |
| `causation_id` | không | command/event gây ra command này |
| `idempotency_key` | có với command mutating | scope = principal + workspace; xem §12 |
| `expected_version` | khi cần | optimistic concurrency; lệch → `VERSION_CONFLICT` |
| `principal` | runtime gắn | client không được tự gửi principal khác; transport local xác thực user hiện tại |
| `payload` | có | typed theo `kind` |

Payload tối thiểu theo nhóm command:

| Command | Payload |
|---|---|
| `session.create` | `{workspace_id, mode: "new"|"existing"}` |
| `session.resume` | `{session_id, from_event: cursor?}` |
| `session.fork` | `{session_id, at_turn_id?}` |
| `turn.submit` | `{session_id, input}` |
| `turn.cancel` | `{turn_id, reason}` |
| `approval.decide` | `{approval_id, decision: "grant"|"deny", operation_hash, decision_version}` |
| `task.retry` | `{task_id, attempt_id}` |

### Ví dụ không hợp lệ

```json
{ "command_id": "cmd_1", "kind": "turn.cancel", "schema_version": 1, "payload": { "turn_id": "trn_done" } }
```

Thiếu `idempotency_key` cho command mutating và turn đã terminal → trả `INVALID_COMMAND`/`INVALID_TRANSITION` **trước** khi tạo side effect.

## 4. CommandReceipt

```json
{
  "command_id": "cmd_01J8Z5C9K2",
  "disposition": "accepted",
  "committed_version": 13,
  "event_cursor": { "session_id": "ses_01J...", "sequence": 41 },
  "result": { "turn_id": "trn_01J..." },
  "error": null,
  "received_at": "2026-09-11T10:00:00Z"
}
```

`disposition`: `accepted` (đã commit state), `rejected` (không commit), `conflict` (idempotency/version), `duplicate` (trả lại receipt cũ). Phân biệt rõ **accepted command** và **operation hoàn tất**: accepted chỉ nghĩa là command/state commit; kết quả side effect xem `ToolResult.effect_status`.

## 5. EventEnvelope

```json
{
  "event_id": "evt_01J...",
  "kind": "tool.call.completed",
  "schema_version": 1,
  "session_id": "ses_01J...",
  "sequence": 42,
  "occurred_at": "2026-09-11T10:00:01Z",
  "correlation_id": "corr_01J...",
  "causation_id": "cmd_01J...",
  "payload": { "tool_call_id": "tl_01J...", "attempt_id": "att_01J...", "effect_status": "COMMITTED" }
}
```

Quy tắc: append-only; `sequence` đơn điệu theo `session_id`; replay chỉ trả dữ liệu; event không chứa secret; payload có schema theo `kind`.

## 6. ResolvedWorkspaceContext

```json
{
  "workspace_id": "wsp_01J...",
  "repository_id": "repo_01J...",
  "principal_id": "prn_dev",
  "canonical_root": "\\\\?\\D:\\code_ca_nhan\\WindAgent\\fixtures\\repo-mini",
  "allowed_paths": ["\\\\?\\D:\\...\\repo-mini\\src", "\\\\?\\D:\\...\\repo-mini\\tests"],
  "denied_paths": ["\\\\?\\D:\\...\\.wind"],
  "network_policy": "deny",
  "sandbox_profile": "workspace_write",
  "authority_snapshot_version": 3,
  "resolved_at": "2026-09-11T10:00:00Z"
}
```

Bất biến: request body/query/header/agent/tool/Python không được override (invariants 10–13); canonicalize trước khi so; runtime root không nằm trong `allowed_paths`.

## 7. ModelRequest / ModelResult

```json
{
  "request_id": "mreq_01J...",
  "model": { "id": "anthropic/claude-sonnet-5", "capabilities": ["tools", "streaming"] },
  "messages": [
    { "role": "system", "blocks": [{ "type": "text", "text": "..." }] },
    { "role": "user", "blocks": [{ "type": "text", "text": "..." }] }
  ],
  "tool_schemas": [
    { "name": "fs.read", "description": "...", "parameters": { "type": "object", "properties": {} } }
  ],
  "budget": { "max_output_tokens": 4096, "max_cost_usd": 0.5, "deadline_ms": 120000 },
  "stream": true,
  "provider_options": {}
}
```

Quy tắc: không credential trong request; `provider_options` chỉ field đã schema cho provider, cấm passthrough tùy ý; usage trả về gồm `input_tokens`, `output_tokens`, `reasoning_tokens`, `cached_tokens`, `cost_usd` (nếu provider cung cấp).

`ModelResult`: `finish_reason` (`stop|length|tool_calls|content_filter|error`), `output_blocks` (text/tool_call/reasoning tách riêng), `usage`, `provider`, `stream_committed` (bool), `error`.

## 8. CanonicalToolCall và ToolResult

```json
{
  "tool_call_id": "tl_01J...",
  "model_request_id": "mreq_01J...",
  "model_response_index": 0,
  "tool_name": "fs.read",
  "normalized_arguments": { "path": "src/calc/statistics.py" },
  "scope": { "workspace_id": "wsp_01J...", "turn_id": "trn_01J..." }
}
```

Bất biến: `tool_call_id` do Rust tạo (ID model gửi chỉ là metadata); arguments normalize + hash cho approval; mỗi `ToolResult` tham chiếu đúng một call/attempt (invariants 61, 62).

```json
{
  "tool_call_id": "tl_01J...",
  "attempt_id": "att_01J...",
  "execution_outcome": "succeeded",
  "effect_status": "COMMITTED",
  "output": { "summary": "read 812 bytes", "artifact_refs": ["art_01J..."] },
  "evidence": [{ "kind": "exit_code", "value": 0 }],
  "error": null
}
```

## 9. ApprovalRequest

```json
{
  "approval_id": "apr_01J...",
  "operation_id": "op_01J...",
  "operation_hash": "sha256:...",
  "principal_id": "prn_dev",
  "workspace_id": "wsp_01J...",
  "tool_name": "shell.exec",
  "arguments_preview": { "command": "python -m pytest tests -q" },
  "scope": { "turn_id": "trn_01J...", "task_id": "tsk_01J..." },
  "expires_at": "2026-09-11T10:05:00Z",
  "decision_version": 1
}
```

Bất biến: approval gắn operation cụ thể (hash), không mở rộng scope; input/quyền đổi → phải đánh giá lại; token không dùng cho thao tác khác (invariants 63, 64).

## 10. VerificationResult

```json
{
  "verdict": "REPAIR",
  "check_ids": ["tests.exit_code", "diff.expected_file"],
  "evidence_refs": ["art_01J...", "evt_01J..."],
  "reason": "pytest exit code 1 sau patch",
  "repair_budget_remaining": 1,
  "owner": "rust-agent-runtime"
}
```

`verdict ∈ {PASS, REPAIR, FAIL}`; chỉ Rust tạo; chưa PASS thì task chưa COMPLETED (invariant 58).

## 11. RuntimeError taxonomy

Bảng dưới là **tóm tắt** các nhóm thường gặp, không phải danh sách đầy đủ. Danh
sách đầy đủ 33 code + category + retryable là [errors.md §2](../contracts/errors.md),
sinh từ `core/kernel/wind-kernel/src/error.rs` và `schemas/errors.schema.json`.

| Code | Nhóm | Retryable | Ghi chú |
|---|---|---|---|
| `INVALID_COMMAND` | validation | không | payload/schema sai |
| `INVALID_TRANSITION` | lifecycle | không | state không cho phép |
| `TURN_ALREADY_ACTIVE` | lifecycle | không | MVP một active turn |
| `VERSION_CONFLICT` | concurrency | có (reload) | `expected_version` lệch |
| `IDEMPOTENCY_PAYLOAD_MISMATCH` | idempotency | không | cùng key, payload khác |
| `PRECONDITION_MISMATCH` | filesystem | có (re-read) | file đổi trước khi apply |
| `PATH_OUTSIDE_WORKSPACE` | authority | không | canonical path ngoài allowed |
| `POLICY_DENIED` | policy | không | deny |
| `APPROVAL_DENIED`/`APPROVAL_EXPIRED`/`APPROVAL_MISMATCH` | approval | không | |
| `SANDBOX_UNAVAILABLE` | sandbox | không | profile không enforce được → từ chối |
| `PROVIDER_TIMEOUT` | provider | có (trước commit) | sau commit → kết thúc stream |
| `PROVIDER_MALFORMED_STREAM` | provider | có (trước commit) | |
| `PROVIDER_RATE_LIMITED` | provider | có | backoff |
| `IPC_MESSAGE_TOO_LARGE` | ipc | không | >1 MiB |
| `IPC_VERSION_MISMATCH` | ipc | không | kill worker |
| `IPC_TIMEOUT` | ipc | có | fallback deterministic |
| `EFFECT_UNKNOWN_REQUIRES_RECONCILE` | tool | có điều kiện | chỉ retry nếu idempotent |
| `INTERNAL` | nội bộ | có điều kiện | có correlation_id |

Error serialization: `{code, message_safe, retryable, correlation_id, details_safe}`; source secret không bao giờ serialize (invariant 65/66); log redaction bắt buộc.

## 12. Idempotency

| Tình huống | Kết quả | Mutation |
|---|---|---|
| Key mới | thực thi, lưu receipt `accepted` | có |
| Key cũ + payload hash giống | trả receipt cũ | không |
| Key cũ + payload hash khác | `IDEMPOTENCY_PAYLOAD_MISMATCH` | không |
| Key cũ + scope khác (principal/workspace) | độc lập | theo command mới |
| Retry sau crash khi receipt thiếu | coi là UNKNOWN, reconcile trước | có điều kiện |

Scope khuyến nghị: `principal_id + workspace_id (+ session_id với command thuộc session)`. Payload hash dùng canonical JSON (sorted keys, no whitespace).

## 13. Versioning

- `schema_version` tăng khi breaking change; thêm field optional không tăng.
- Rust↔Python `protocol_version` (bắt đầu 1) kiểm ở handshake; mismatch → từ chối worker (ADR-009).
- Migration DB có `schema_versions` riêng (ADR-012); không đồng nhất số version DB với protocol version.
- Client cũ gửi `schema_version` thấp hơn phải bị từ chối có thông báo, không tự đoán.

## 14. IPC v1 (Rust ↔ Python)

Request (JSON-RPC 2.0, newline-delimited):

```json
{"jsonrpc":"2.0","id":"req-1","method":"handshake","params":{"protocol_version":1}}
{"jsonrpc":"2.0","id":"req-2","method":"create_plan","params":{"task_brief":"...","max_steps":6,"budget_tokens":2000}}
```

Response/error:

```json
{"jsonrpc":"2.0","id":"req-2","result":{"protocol_version":1,"plan":{...},"confidence":0.7}}
{"jsonrpc":"2.0","id":"req-2","error":{"code":-32601,"message":"METHOD_NOT_FOUND"}}
```

Quy tắc: stdout chỉ protocol, log ra stderr; message ≤1 MiB; timeout bounded; worker có thể gửi request ngược `model.request` nhưng Rust phục vụ và giới hạn budget; output advisory phải validate schema + scope trước khi dùng.

## 15. Ví dụ theo UC

- **UC-10**: gửi `turn.cancel` 2 lần cùng `idempotency_key` → lần 2 `duplicate` + receipt cũ.
- **UC-07 resume**: `session.resume` sau crash → receipt chứa `event_cursor` hiện tại; attempt DISPATCHING/RUNNING trả `EFFECT_UNKNOWN_REQUIRES_RECONCILE` nếu chưa xử lý.
- **UC-08**: stream đã `stream_committed=true` rồi provider lỗi → `ModelResult.finish_reason=error`, giữ output đã persist, không fallback.
- **UC-11**: `VerificationResult{verdict: FAIL}` → turn/task không COMPLETED; `recovery.*` events.

## 16. Tham chiếu

- [Lifecycle contracts](lifecycle-contracts.md)
- [Authority boundaries](authority-boundaries.md)
- [ADR-003](../adr/ADR-003-state-event-idempotency.md), [ADR-008](../adr/ADR-008-stream-commitment-and-budget.md), [ADR-009](../adr/ADR-009-rust-python-protocol.md)
- [MVP acceptance](../operations/mvp-acceptance.md)

## 17. Control protocol v2 addendum (FX01)

Control protocol v2 thêm `execution.get` và phân biệt rõ hai thời điểm:

1. `task.execute`/explicit `task.create` trả receipt sau khi durable acceptance đã commit:
   `accepted=true`, `operation_id`, `turn_id`, `execution_state=QUEUED`.
2. Client poll `execution.get(operation_id)` để nhận state và terminal result.

Response task v2 dùng `session_id`/`session_state` làm định danh và state authoritative.
`task_id`/`state` được giữ làm alias tương thích với client v1. Nếu coding path chưa tạo
domain task record, `domain_task_id` và `domain_task_state` là `null`; server không dựng
một task giả từ session.

Server nhận protocol v1–v2 trong giai đoạn chuyển tiếp. Field mới là additive; client v2
không được dùng acceptance receipt như delivery result. Idempotency của execution dựa
trên scope + key + canonical payload digest và trả lại cùng `operation_id`/`turn_id` khi
replay cùng payload.

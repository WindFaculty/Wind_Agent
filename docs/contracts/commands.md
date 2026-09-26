# Commands v1

Trạng thái: chốt ở G00-03. Nguồn ngữ nghĩa đầy đủ + ví dụ: [protocol-v1](../architecture/protocol-v1.md) §3–§4. Schema: [command-envelope.schema.json](../../schemas/command-envelope.schema.json).

## 1. CommandEnvelope

| Field | Bắt buộc | Ngữ nghĩa |
|---|---|---|
| `command_id` | có | ID command, duy nhất theo principal |
| `kind` | có | Loại command (enum §3) |
| `schema_version` | có | `const 1`; version khác bị từ chối |
| `correlation_id` | có | Xuyên suốt chuỗi xử lý |
| `causation_id` | không | Command/event gây ra command này |
| `idempotency_key` | có (mọi kind) | Bắt buộc trên `CommandEnvelope` (`IdempotencyKey`, không phải `Option` — `core/protocol/wind-protocol/src/command.rs:165`). Scope thực thi = `prn:{principal}\|wsp:{workspace}\|cmd:{kind}` (`command_runtime.rs:28-44`) — **không có `session_id`**, và cùng key ở khác `kind` là scope khác nên chạy như key mới |
| `expected_version` | khi cần | Optimistic concurrency; lệch → `VERSION_CONFLICT` |
| `principal` | runtime gắn | Client không tự gửi principal khác |
| `payload` | có | Typed theo `kind` |

Ghi chú chuẩn hóa so với bản đề xuất G00:

- `command_type` của bản đề xuất tương ứng `kind`.
- `workspace_id`/`session_id` không nằm ở envelope mà ở payload (tra cứu) — envelope chỉ mang principal đã xác thực.
- `issued_at` không nhận từ client; thời điểm authoritative là `received_at` trên receipt do runtime tạo. Deadline in-process đo elapsed, không tin thời gian client/model.

## 2. Command kinds v1

`session.create`, `session.start`, `session.pause`, `session.resume`, `session.complete`, `session.cancel`, `session.archive`, `session.fork`, `turn.submit`, `turn.cancel`, `task.retry`, `approval.decide`.

Payload tối thiểu: xem [protocol-v1](../architecture/protocol-v1.md) §3.

## 3. CommandReceipt

```json
{
  "command_id": "cmd_01J8Z5C9K2",
  "disposition": "accepted",
  "committed_version": 13,
  "event_cursor": { "session_id": "ses_01J8Z5C9K2", "sequence": 41 },
  "result": { "turn_id": "trn_01J8Z5C9K2" },
  "error": null,
  "received_at": "2026-09-11T10:00:00Z"
}
```

`disposition`: `accepted` | `rejected` | `conflict` | `duplicate`. Phân biệt rõ **accepted command** (state/receipt đã commit) và **operation hoàn tất** (side effect: xem `ToolResult.effect_status`).

## 4. Validation order (bắt buộc)

1. Schema/version/payload → `INVALID_COMMAND`.
2. Idempotency (key/payload hash) → `duplicate` hoặc `IDEMPOTENCY_PAYLOAD_MISMATCH`.
3. `expected_version` → `VERSION_CONFLICT`.
4. Transition/guard → `INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, `SESSION_TERMINAL`.
5. Chỉ sau đó mới tạo side effect (không có executor nào được gọi ở bước 1–4).

Test: G00-03 T01/T02/T04, evidence [evidence/g00/contracts/run.json](../../evidence/g00/contracts/run.json).

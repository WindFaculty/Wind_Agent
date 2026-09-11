# Events v1

Trạng thái: chốt ở G00-03. Nguồn ngữ nghĩa đầy đủ + ví dụ: [protocol-v1](../architecture/protocol-v1.md) §5. Catalog: [lifecycle-contracts](../architecture/lifecycle-contracts.md) §8. Schema: [event-envelope.schema.json](../../schemas/event-envelope.schema.json).

## 1. EventEnvelope

| Field | Bắt buộc | Ngữ nghĩa |
|---|---|---|
| `event_id` | có | ID opaque |
| `kind` | có | Dotted lowercase (`session.created`, `tool.call.completed`) |
| `schema_version` | có | `const 1` |
| `session_id` | có (nullable) | Null cho event toàn cục không thuộc session |
| `sequence` | có (nullable) | Đơn điệu tăng theo `session_id`; null khi không thuộc session |
| `occurred_at` | có | UTC ISO-8601 |
| `correlation_id` | có | Xuyên suốt chuỗi |
| `causation_id` | có (nullable) | Command/event gây ra |
| `durability` | không | `durable`/`transient` (metadata phân loại) |
| `payload` | có | Schema theo `kind` |

## 2. Quy tắc bất biến

1. **Append-only**; không update/xóa event.
2. `sequence` đơn điệu theo session, không nhân bản (unique `(session_id, sequence)`); event không thuộc session không có sequence.
3. Authority state + durable event + command receipt commit **cùng transaction** (ADR-003).
4. Publish cho subscriber sau commit; subscriber dùng cursor để đọc bù; replay chỉ trả dữ liệu, **không gọi executor**.
5. Event không chứa secret; payload theo schema; field lạ bị từ chối.
6. `correlation_id`/`causation_id` cho phép dựng chuỗi command → event → attempt.

## 3. Phân loại MVP

- **Durable**: `session.*`, `turn.*`, `task.*`, `agent.*`, `plan.*`, `approval.*`, `tool.call.*`, `verification.*`, `artifact.*`, `recovery.*`, `intelligence.restarted/crashed`.
- **Transient/batch được phép**: `model.token.received`, tiến trình trung gian.
- **Bắt buộc có trước commit turn**: model request/usage cuối, tool result/effect status, verification verdict.

## 4. Transition table ↔ event

Mỗi transition hợp lệ trong [state machines](state-machines.md) ghi đúng event cột `EVENT`; invalid transition không sinh event và trả mã lỗi tương ứng (`INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, …).

Test: G00-03 T01/T03/T04; evidence [evidence/g00/contracts/run.json](../../evidence/g00/contracts/run.json).

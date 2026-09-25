# Errors v1

Trạng thái: chốt ở G00-03. Nguồn ngữ nghĩa đầy đủ: [protocol-v1](../architecture/protocol-v1.md) §11. Schema: [errors.schema.json](../../schemas/errors.schema.json).

## 1. Nguyên tắc

1. Không biến mọi lỗi thành `"something went wrong"`: lỗi public có **stable code** + category.
2. Serialization công khai: `{code, message_safe, retryable, correlation_id, details_safe}`.
3. `message_safe`/`details_safe` không chứa secret, key, nội dung file nhạy cảm (invariants 65/66); log redaction bắt buộc.
4. Mapping internal → public **deterministic**: bảng dưới; unknown kind → `INTERNAL`.
5. `retryable` chỉ là gợi ý; retry tự động vẫn phải qua policy/verification (đặc biệt effect `UNKNOWN`).

## 2. Category taxonomy (G00-03)

Nguồn chuẩn: `core/kernel/wind-kernel/src/error.rs` (`ErrorCode::category()`);
bảng dưới và `x-error-categories` trong schema phải khớp nó.

| Category | Codes |
|---|---|
| ValidationError | `INVALID_COMMAND`, `CONTEXT_OVERFLOW` |
| AuthorizationError | `PATH_OUTSIDE_WORKSPACE`, `POLICY_DENIED`, `APPROVAL_DENIED`, `APPROVAL_EXPIRED`, `APPROVAL_MISMATCH`, `PROVIDER_AUTHENTICATION` |
| ConflictError | `INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, `SESSION_TERMINAL`, `TASK_ALREADY_CLAIMED`, `VERSION_CONFLICT`, `IDEMPOTENCY_PAYLOAD_MISMATCH`, `PRECONDITION_MISMATCH` |
| NotFoundError | `NOT_FOUND`, `WORKSPACE_UNRESOLVED` |
| CapabilityUnsupported | `SANDBOX_UNAVAILABLE`, `CAPABILITY_UNSUPPORTED` |
| TimeoutError | `PROVIDER_TIMEOUT`, `IPC_TIMEOUT` |
| CancelledError | `CANCELLED` |
| ProviderError | `PROVIDER_MALFORMED_STREAM`, `PROVIDER_RATE_LIMITED`, `PROVIDER_CONNECTION`, `PROVIDER_INTERNAL` |
| ToolError | `EFFECT_UNKNOWN_REQUIRES_RECONCILE`, `LAUNCH_FAILED` |
| StorageError | `STORAGE_ERROR` |
| ProtocolError | `IPC_MESSAGE_TOO_LARGE`, `IPC_VERSION_MISMATCH`, `PROTOCOL_ERROR` |
| InternalError | `INTERNAL` |

Tổng 33 code. Mapping machine-readable: `x-error-categories` trong schema. Test
`every_code_has_category_and_retryable` trong `core/kernel/wind-kernel/src/error.rs`
xác nhận mọi code có category + retryable, và unknown internal kind → `INTERNAL`.

## 3. Retryability (trích protocol-v1 §11)

- Không retry: validation, authority/policy, approval deny/expire, capability unsupported, idempotency mismatch.
- Có điều kiện: `VERSION_CONFLICT` (reload), `PRECONDITION_MISMATCH` (re-read), `PROVIDER_TIMEOUT`/`PROVIDER_MALFORMED_STREAM` (chỉ trước stream commitment), `IPC_TIMEOUT` (fallback deterministic), `EFFECT_UNKNOWN_REQUIRES_RECONCILE` (chỉ khi idempotent), `INTERNAL` (có correlation_id).
- Sau stream commitment: kết thúc stream với lỗi rõ, không ghép provider khác (invariant 28/29).

## 4. Ánh xạ CLI exit code (G01 thực thi)

`INVALID_COMMAND` → 2; `POLICY_DENIED`/`APPROVAL_DENIED` → 10; `APPROVAL_EXPIRED` → 11; `CANCELLED` → 12; verification fail → 13; `TURN_ALREADY_ACTIVE`/`VERSION_CONFLICT`/idempotency → 14; `PATH_OUTSIDE_WORKSPACE`/lỗi workspace khác → 20; còn lại → 70. Bảng này được G01 in trong CLI contract; bề mặt sản phẩm hiện hành (frozen tại P22): [cli.md](cli.md).

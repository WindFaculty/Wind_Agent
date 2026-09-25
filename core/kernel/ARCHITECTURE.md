# wind-kernel — Architecture (P02)

## 1. Vai trò

Kernel sở hữu primitive vocabulary dùng chung cho mọi capability:

```text
identity/      typed IDs + validation (IdError, ID_SPECS)
error/         ErrorCategory, ErrorCode, DomainError, RuntimeError, Result
time/          Timestamp, Clock, SystemClock
cancellation/  CancellationToken, CancellationReason (cooperative, idempotent)
event/         EventMetadata (event id + correlation id + timestamp)
```

Kernel **không** sở hữu: turn/session state machine, model/tool/provider
concept, approval/policy, workspace authority, persistence, transport.

## 2. Dependency direction

```text
apps -> runtime -> core -> kernel
adapters --implements--> core ports
platform -/-> core business
```

Quy tắc thực thi:

| Gate | Cơ chế |
|---|---|
| Kernel không phụ thuộc crate business/infrastructure | `POLICIES` trong `apps/cli/src/deps.rs` + `scripts/check-deps.ps1` |
| Kernel không chứa business concept / infra API | `core/kernel/wind-kernel/tests/kernel_purity.rs` |
| Compatibility re-export tường minh (không glob) | `tests/architecture/public_surface.rs` |
| Không god-file | `tests/architecture/file_size.rs` |

## 3. Compatibility (P13 final)

Các bridge của giai đoạn migration (P02 → P13) đã bị xoá:

```text
caller cũ --wind_domain::SessionId--> wind-domain (xoá ở P13)
caller mới --wind_kernel::SessionId--> wind-kernel (owner)
```

- `wind-domain::ids` / `wind-domain::error` / `wind-domain::value` và
  `wind-contracts::*` không còn tồn tại.
- `CancelToken` (tên cũ) và `CancellationToken` (tên contract) cùng được
  `wind-kernel` export với cùng type identity; không còn wrapper
  `ProviderError` nào.

## 4. Invariants

```text
ID:         validate prefix/body/length; opaque; distinct types
ErrorCode:  deterministic as_str/parse/category/retryable
RuntimeError: {code, message_safe, retryable, correlation_id, details_safe}
Timestamp:  canonical UTC "Z" serialization; RFC3339 parse
CancellationToken: cancel idempotent; check/wait_timeout observe cancellation
EventMetadata: capability-neutral; no kind/payload/durability/sequence semantics
```

## 5. Phạm vi P02

```text
di chuyển:  wind-domain ids/error + wind-contracts Clock/CancelToken
không đổi:  behavior, schema, public API qua compatibility bridge
bổ sung:    contract names `CancellationToken`, `CancellationReason`,
            `EventMetadata`, `Result` dưới dạng primitive không nối vào runtime
```

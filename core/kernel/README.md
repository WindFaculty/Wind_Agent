# wind-kernel

Shared runtime primitives của WindAgent Core V2 (P02). Crate này cực nhỏ và
không chứa business concept.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Mở file |
|---|---|
| Thêm/sửa typed ID (`SessionId`, `TurnId`, ...) | `src/identity.rs` |
| Thêm/sửa public error code (`ErrorCode`, `RuntimeError`) | `src/error.rs` |
| Error taxonomy nội bộ (`DomainError`, `InternalErrorKind`) | `src/error.rs` |
| Timestamp parse/serialize (RFC3339 `Z`) | `src/time.rs` |
| `Clock` port / `SystemClock` | `src/time.rs` |
| Cooperative cancellation (`CancellationToken`, reason) | `src/cancellation.rs` |
| Shared event identity/time/correlation metadata | `src/event.rs` |
| Duyệt public surface (allowlist) | `tests/kernel_purity.rs` |

## Rules

```text
kernel != business:
  TurnState, SessionState, AgentStrategy, Model, Tool,
  Provider, Approval, Workspace  -> KHÔNG thuộc kernel

kernel != infrastructure:
  rusqlite, reqwest, windows-sys, tokio, clap, tauri -> KHÔNG thuộc kernel
```

`tests/kernel_purity.rs` chặn cả hai nhóm trên và freeze public surface: thêm
module/item public mới phải sửa allowlist trong test đó (review có chủ đích).

## Compatibility bridge (P02 → P13)

`wind-domain` re-export các item của kernel. `wind-contracts::model::CancelToken`
là wrapper mỏng để giữ nguyên signature `check() -> Result<(), ProviderError>`;
caller cũ không cần đổi import hoặc error mapping:

```rust
// wind-domain/src/ids.rs, error.rs, value.rs
pub use wind_kernel::identity::{SessionId, TurnId, ...};
pub use wind_kernel::error::{ErrorCode, RuntimeError, ...};
pub use wind_kernel::time::Timestamp;
```

Trong kernel, tên cũ `CancelToken` và tên contract `CancellationToken` có cùng
type identity. Wrapper chỉ tồn tại tại compatibility boundary của
`wind-contracts` và sẽ được loại bỏ cùng crate compatibility ở P13.

## Chạy test

```powershell
cargo test -p wind-kernel           # unit + kernel_purity
cargo clippy -p wind-kernel --all-targets -- -D warnings
```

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
| Derive helper dùng chung (typed ID / error) | `src/macros.rs` |
| Re-export surface của crate | `src/lib.rs` |
| Duyệt public surface (allowlist) | `tests/kernel_purity.rs` |
| Contract typed ID / error / cancellation | `tests/domain_contract.rs` |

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

## Compatibility (P13 final)

Các bridge `wind-domain`/`wind-contracts` đã bị xoá ở P13; caller import trực
tiếp `wind_kernel::*`. Trong kernel, tên cũ `CancelToken` và tên contract
`CancellationToken` có cùng type identity và cùng được export dưới dạng alias —
không còn wrapper hay crate trung gian.

## Chạy test

```powershell
cargo test -p wind-kernel           # unit + kernel_purity
cargo clippy -p wind-kernel --all-targets -- -D warnings
```

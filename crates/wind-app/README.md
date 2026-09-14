# wind-app — Compatibility Bridge (P12)

Từ P12, composition root nằm tại `runtime/wind-runtime`. Crate này chỉ còn
re-export tường minh bề mặt cũ (không glob, không logic) để caller pre-P12
compile được trong lúc chuyển đổi:

```rust
pub use wind_runtime::Runtime;       // alias của WindRuntime
pub use wind_runtime::{AppError, RuntimeOptions, ...};
```

- `tests/dependency_rules.rs` khoá bất biến: chỉ phụ thuộc `wind-runtime`,
  không glob re-export, không implementation.
- P13 xoá crate này cùng các bridge khác (`wind-domain`, `wind-contracts`,
  `wind-storage`, ...). Xem `docs/refactor/migration-ledger.md`.

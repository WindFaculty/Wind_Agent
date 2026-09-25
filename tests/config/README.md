# tests/config

Configuration test thực tế nằm ở target đã đăng ký
`infrastructure/platform/wind-platform/tests/config_contract.rs` (CONFIG-001..007)
cùng `infrastructure/platform/wind-platform/tests/log_contract.rs`.

Chạy:

```powershell
cargo test -p wind-platform --test config_contract
cargo test -p wind-platform --test log_contract
cargo run -p wind-cli -- config check
```

Loader: `infrastructure/platform/wind-platform/src/configuration/`.
Mô tả lớp cấu hình, precedence và allowlist biến môi trường: [development-setup.md](../../docs/operations/development-setup.md).

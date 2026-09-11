# tests/contracts

Đây là thư mục điều hướng; contract test thực tế nằm ở target đã đăng ký:

- Rust: `crates/wind-contracts/tests/contracts.rs`, `tests/schema_drift.rs`
- Python: `schemas/tests/test_contracts.py`
- Golden fixtures: `schemas/examples/`

Chạy:

```powershell
cargo test -p wind-contracts --locked --all-features
uv run --locked pytest schemas/tests -q
```

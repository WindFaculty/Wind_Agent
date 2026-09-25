# tests/contracts

Đây là thư mục điều hướng; contract test thực tế nằm ở target đã đăng ký:

- Rust wire envelope: `core/protocol/wind-protocol/tests/contracts.rs`
- Rust schema drift: `core/protocol/wind-protocol/tests/schema_drift.rs`
- Rust model contract/drift: `services/router/wind-model/tests/model_contract.rs`,
  `services/router/wind-model/tests/model_schema_drift.rs`
- Python: `schemas/tests/test_contracts.py`
- Golden fixtures: `schemas/examples/`

Chạy:

```powershell
cargo test -p wind-protocol --locked --all-features
cargo test -p wind-model --locked --test model_schema_drift
uv run --locked pytest schemas/tests -q
```

Danh mục schema sinh tự động: [schemas/README.md](../../schemas/README.md).

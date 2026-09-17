# Schemas — Hợp đồng G00/G01

JSON Schema 2020-12 cho các envelope của [protocol v1](../docs/architecture/protocol-v1.md).

Từ G01, nguồn chuẩn là **Rust** (`wind-domain` + `wind-contracts`); schema được
sinh tự động và CI chặn drift (ADR-012, G01-03):

```text
Canonical Rust types
        |
        v
wind_contracts::schema::generate_all()
        |
        +-- schemas/*.schema.json  (committed)
```

| File | Contract | Nguồn sinh |
|---|---|---|
| `command-envelope.schema.json` | `CommandEnvelope`, `CommandReceipt` | generated (`CommandKind::ALL`, canonical fields) |
| `event-envelope.schema.json` | `EventEnvelope` (durable/transient) | generated |
| `errors.schema.json` | `RuntimeError`, error code + category map | generated (`ErrorCode::ALL`, `ErrorCategory::ALL`) |
| `ids.schema.json` | 16 canonical ID types + prefix pattern | generated (`wind_domain::ID_SPECS`) |
| `control-envelope.schema.json` | WA03 host control plane request/response + method allowlist | generated (`ControlMethod::ALL`) |
| `protocol-version.json` | `schema_version`/`protocol_version` | generated |
| `ipc-v1.schema.json` | JSON-RPC 2.0 Rust ↔ Python (`protocol_version=1`) | G00 hand-authored; G05 đưa vào generator khi worker protocol chốt |

Quy ước: `schema_version`/`protocol_version` const `1`; version khác bị từ chối,
không tự đoán. Field lạ bị từ chối (`additionalProperties: false`).

## Sinh và kiểm tra drift

```powershell
cargo run -p wind-cli -- schema generate   # writer duy nhất
cargo run -p wind-cli -- schema check      # exit 2 khi drift
```

CI (`ci-schema`) chạy `schema check` sau `checkout`; developer sửa contract mà
quên regenerate → CI FAIL (CONTRACT-005).

## Chạy test

```powershell
uv run --locked pytest schemas/tests -q    # contract test G00-03 T01–T06
cargo test -p wind-contracts --test schema_drift
```

Test Python bao phủ transition table, idempotency, schema round-trip, version
rejection, error mapping, IPC malformed input và ghi evidence vào
[`evidence/g00/contracts/run.json`](../evidence/g00/contracts/run.json).
Serde round-trip phía Rust nằm ở `crates/wind-contracts/tests/contracts.rs`.

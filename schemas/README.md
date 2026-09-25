# Schemas — hợp đồng wire của Wind

JSON Schema 2020-12 cho các envelope của [protocol v1](../docs/architecture/protocol-v1.md).
Danh mục đầy đủ: [events](../docs/contracts/events.md), [lifecycle-contracts](../docs/architecture/lifecycle-contracts.md).

Nguồn chuẩn là **Rust**: `wind-kernel` (ID/error) + `wind-protocol` (wire envelope)
+ `wind-model` (model protocol). Schema được sinh tự động và CI chặn drift
(ADR-012):

```text
Canonical Rust types
        |
        v
wind_runtime::diagnostics::schema::generate_all()
        |
        +-- schemas/*.schema.json  (committed)
```

## File trong `schemas/`

| File | Contract | Nguồn sinh |
|---|---|---|
| `command-envelope.schema.json` | `CommandEnvelope`, `CommandReceipt` | `wind-protocol` (`CommandKind::ALL`) |
| `event-envelope.schema.json` | `EventEnvelope` (durable/transient) | `wind-protocol` |
| `errors.schema.json` | `RuntimeError` + error code/category map | `wind-protocol` (`ErrorCode::ALL`, `ErrorCategory::ALL`) |
| `ids.schema.json` | 17 canonical ID types + prefix pattern | `wind-protocol` (`wind_kernel::ID_SPECS`) |
| `control-envelope.schema.json` | host control plane request/response + method allowlist | `wind-protocol` (`ControlMethod::ALL`) |
| `model-protocol.schema.json` | model request/response/tool-call wire shape | `wind-model` (`wind_model::schema`) |
| `protocol-version.json` | `schema_version` / `protocol_version` | `wind-protocol` |
| `ipc-v1.schema.json` | JSON-RPC 2.0 Rust ↔ Python (`protocol_version=1`) | G00 hand-authored (không do generator sinh) |

Quy ước: `schema_version`/`protocol_version` là hằng số; version khác bị từ chối,
không tự đoán. Field lạ bị từ chối (`additionalProperties: false`).

## Sinh và kiểm tra drift

```powershell
cargo run -p wind-cli -- schema generate   # writer duy nhất
cargo run -p wind-cli -- schema check      # exit 2 khi drift
```

CI (`ci-schema`) chạy `schema check` sau `checkout`; developer sửa contract mà
quên regenerate → CI FAIL.

## Chạy test

```powershell
uv run --locked pytest schemas/tests -q         # contract test Python
cargo test -p wind-protocol --test schema_drift
cargo test -p wind-model --test model_schema_drift
```

Test Python bao phủ transition table, idempotency, schema round-trip, version
rejection, error mapping, IPC malformed input và ghi evidence vào
[`evidence/g00/contracts/run.json`](../evidence/g00/contracts/run.json).
Serde round-trip phía Rust nằm ở `core/protocol/wind-protocol/tests/contracts.rs`.

# Schemas — Hợp đồng G00

JSON Schema 2020-12 cho các envelope của [protocol v1](../docs/architecture/protocol-v1.md). Đây là artifact G00-03; `wind-domain`/`wind-contracts` sở hữu nguồn Rust tương ứng từ G01 (sinh schema, chống drift trong CI).

| File | Contract | Nguồn ngữ nghĩa |
|---|---|---|
| `command-envelope.schema.json` | `CommandEnvelope`, `CommandReceipt` | [commands.md](../docs/contracts/commands.md) |
| `event-envelope.schema.json` | `EventEnvelope` (durable/transient) | [events.md](../docs/contracts/events.md) |
| `errors.schema.json` | `RuntimeError`, error code + category map | [errors.md](../docs/contracts/errors.md) |
| `ipc-v1.schema.json` | JSON-RPC 2.0 Rust ↔ Python (`protocol_version=1`) | [ipc-v1.md](../docs/contracts/ipc-v1.md) |

Quy ước: `schema_version`/`protocol_version` const `1`; version khác bị từ chối, không tự đoán. Field lạ bị từ chối (`additionalProperties: false`).

## Chạy test

```powershell
python -m pytest schemas/tests -q
```

Test bao phủ G00-03 T01–T06: transition table, idempotency, schema round-trip, version rejection, error mapping, IPC malformed input. Evidence tự ghi vào [`evidence/g00/contracts/run.json`](../evidence/g00/contracts/run.json).

Yêu cầu: Python 3.11 + `jsonschema` (có sẵn trong môi trường dev). Serde round-trip phía Rust thuộc G01-P2 khi domain types tồn tại.

# IPC Protocol v1 (Rust ↔ Python worker)

Trạng thái: chốt ở G00-03/G00-06. Nguồn ngữ nghĩa đầy đủ: [protocol-v1](../architecture/protocol-v1.md) §14, [ADR-009](../adr/ADR-009-rust-python-protocol.md). Schema: [ipc-v1.schema.json](../../schemas/ipc-v1.schema.json). Evidence: [SP-05](../architecture/spikes/SP-05-python-ipc.md), `spikes/SP-05-ipc/evidence/run.json`.

## 1. Khung message

JSON-RPC 2.0, newline-delimited, qua stdio. **stdout chỉ chứa protocol; log ra stderr.**

| Thành phần | Quy định |
|---|---|
| `protocol_version` | `1`; kiểm ở handshake, mismatch → kill worker (SP-05 IPC-02) |
| `schema_version` | per-method params/result; thêm field optional không tăng version |
| `request_id` (`id`) | string/integer; response khớp id; stale response sau timeout/restart bị bỏ theo generation |
| `method` | enum: `handshake`, `create_plan`, `replan`, `review_result`, `classify_task`, `choose_strategy`, `semantic_verify`, `model.request`, `cancel`, `health`, `heartbeat`, `shutdown` |
| `params` | object; schema per-method |
| `result` | object; advisory data đã schema hóa |
| `error` | `{code, message, data?}`; mã JSON-RPC + mã IPC (-32002…-32004) |
| `cancel` | request `cancel` với `target_request_id`; worker trả `-32003 IPC_REQUEST_CANCELLED` nếu kịp |
| `heartbeat`/`health` | liveness cho worker manager; hang → timeout bounded + restart (SP-05 IPC-06) |
| Giới hạn message | **1 MiB** (`x-ipc-message-size-limit-bytes`); vượt → `-32002 IPC_MESSAGE_TOO_LARGE`, host không crash (SP-05 IPC-04/05) |

## 2. Ví dụ

```json
{"jsonrpc":"2.0","id":"req-1","method":"handshake","params":{"protocol_version":1}}
{"jsonrpc":"2.0","id":"req-2","method":"create_plan","params":{"task_brief":"fix failing test","max_steps":6,"budget_tokens":2000}}
{"jsonrpc":"2.0","id":"req-2","result":{"protocol_version":1,"plan":{"steps":[]},"confidence":0.7}}
{"jsonrpc":"2.0","id":"req-2","error":{"code":-32601,"message":"METHOD_NOT_FOUND"}}
```

## 3. Model mediation

Worker **không** có provider API key và không tự gọi provider. Muốn model, worker gửi request ngược `model.request`; Rust gateway phục vụ trong budget/scope được cấp (SP-05 IPC-09). Model call do Rust thực hiện; kết quả trả advisory.

## 4. Vòng đời worker

- Rust spawn/health/heartbeat/monitor/restart/shutdown; backoff + restart budget; env tối thiểu, cwd scratch; không authority DB write (SP-05 IPC-06/07/08).
- Worker crash/hang không làm mất authority state; response cũ bị bỏ theo generation.
- Fallback deterministic khi Python unavailable (invariant 100).

## 5. Test

G00-03 T06 (malformed/unknown method/oversize/version) + SP-05 IPC-01..09. Evidence: [evidence/g00/contracts/run.json](../../evidence/g00/contracts/run.json), [evidence/g00/ipc/](../../evidence/g00/ipc/).

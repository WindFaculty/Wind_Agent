# Idempotency v1

Trạng thái: chốt ở G00-03. Nguồn ngữ nghĩa đầy đủ: [protocol-v1](../architecture/protocol-v1.md) §12, [ADR-003](../adr/ADR-003-state-event-idempotency.md).

## 1. Semantics

```text
same key + same payload
        ↓
return existing receipt (disposition=duplicate, không mutation mới)

same key + different payload
        ↓
CONFLICT — IDEMPOTENCY_PAYLOAD_MISMATCH (không mutation)
```

| Tình huống | Kết quả | Mutation |
|---|---|---|
| Key mới | thực thi, lưu receipt `accepted` | có |
| Key cũ + payload hash giống | trả receipt cũ (`duplicate`) | không |
| Key cũ + payload hash khác | `IDEMPOTENCY_PAYLOAD_MISMATCH` | không |
| Key cũ + scope khác (principal/workspace) | độc lập, xử lý như key mới | theo command mới |
| Retry sau crash khi receipt thiếu | coi là `UNKNOWN`, reconcile trước | có điều kiện |

## 2. Scope và hash

- Scope thật: `principal_id + workspace_id + command_kind` — `CommandScope::key()`
  sinh `prn:{principal}|wsp:{workspace}|cmd:{kind}` (`infrastructure/adapters/wind-adapters/src/messaging/command_runtime.rs:28-44`).
  **Không có `session_id` trong scope**, và cùng một key ở hai `command_kind` khác nhau
  là hai scope khác nhau nên chạy như key mới, không phải duplicate.
- Payload hash: canonical JSON (sorted keys, không whitespace) rồi SHA-256.
- Bảng storage (G02): `command_idempotency` (`migrations/sqlite/0001_initial.sql:70-84`),
  PK `(scope, idempotency_key)`; mỗi hàng chứa `disposition`, `payload_hash`,
  `committed_version` = revision đã commit, `event_cursor` và `result` — tức là
  receipt của lần chạy đầu. **Không có bảng `idempotency_keys`.**

## 3. Liên hệ side effect

- Idempotency bảo vệ **command/state**, không tự bảo vệ side effect bên ngoài.
- Tool attempt được persist trước dispatch; `effect_status=UNKNOWN` không tự retry trừ khi chứng minh idempotent/reconcile (ADR-007).
- Receipt thiếu không chứng minh side effect chưa xảy ra.

## 4. Test

G00-03 T02 (contract test) + SP-03 T4 (SQLite ledger) + UC-10 (G02/G04 acceptance). Evidence: [evidence/g00/contracts/run.json](../../evidence/g00/contracts/run.json), `spikes/SP-03-sqlite/evidence/run.json`.

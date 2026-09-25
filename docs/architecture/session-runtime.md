# Session runtime (G02)

Trạng thái: triển khai G02; cập nhật layout sau khi cây thư mục được dịch lại. Nguồn quyết định: [ADR-002](../adr/ADR-002-session-turn-task-agent-lifecycle.md), [ADR-003](../adr/ADR-003-state-event-idempotency.md), [lifecycle-contracts](lifecycle-contracts.md), [idempotency](../contracts/idempotency.md).

Crates: `agent/session/wind-session` (domain + lifecycle + recovery),
`infrastructure/adapters/wind-adapters/src/messaging` (command runtime + event
store), `runtime/workspace/wind-workspace`, compose bởi `runtime/wind-runtime`.

## 1. Vertical slice

```text
CLI → wind-runtime → command runtime → session command handler
    → session domain transition (agent/session/wind-session/src/domain/state.rs)
    → SessionRepository + EventRepository (một transaction)
    → CommandIdempotencyRepository (cùng transaction)
    → COMMIT → CommandReceipt (accepted) → publish sau commit
```

`wind session create` → `SessionId`; `wind session show/history` đọc lại từ SQLite; kill process rồi chạy lại giữ nguyên state/event.

## 2. Session lifecycle

State: `CREATED`, `ACTIVE`, `PAUSED`, `COMPLETED`, `CANCELLED`, `FAILED` (+ `archived_at`). Bảng chuyển:

| Command | From | To | Ghi chú |
|---|---|---|---|
| `session.create` | — | CREATED | workspace resolve trước, principal từ host/config |
| `session.start` | CREATED | ACTIVE | |
| `session.pause` | ACTIVE | PAUSED | durable; restart không tự RUNNING |
| `session.resume` | PAUSED | ACTIVE | từ authority state |
| `session.complete` | ACTIVE | COMPLETED | guard: không còn turn non-terminal |
| `session.cancel` | ACTIVE/PAUSED | CANCELLED | terminal |
| `session.fork` | bất kỳ tồn tại | session mới CREATED | lineage `forked_from_session_id`; source không đổi |
| `session.archive` | terminal hoặc PAUSED | (giữ state) + `archived_at` | history còn nguyên |

Sai chuyển → `INVALID_TRANSITION` (Conflict); session terminal không mở lại. Fork từ ACTIVE được hỗ trợ (demo G02 §36 cần); bảng canonical chỉ yêu cầu tối thiểu terminal.

Domain transition nằm ở `agent/session/wind-session/src/domain/state.rs` (`session_transition`, thuần, unit-tested); repository không tự quyết transition (G02-03 §Quy tắc).

## 3. Command + idempotency

`CommandEnvelope` (G00-03) giữ nguyên field: `command_id`, `kind`, `schema_version`, `correlation_id`, `causation_id`, `idempotency_key`, `expected_version`, `principal`, `payload`.

Scope idempotency = `principal + workspace + command kind` (`command_idempotency` PK). Fingerprint = canonical JSON payload (sorted keys, no whitespace) → SHA-256.

| Tình huống | Kết quả | Mutation |
|---|---|---|
| Key mới | `accepted`, lưu receipt cùng transaction | có |
| Cùng key + cùng hash | receipt cũ, `duplicate` | không |
| Cùng key + khác hash | `IDEMPOTENCY_PAYLOAD_MISMATCH` (Conflict) | không |
| Crash sau COMMIT, client retry | trả result đã commit | không |
| Command bị reject (invalid transition…) | receipt `conflict/rejected`, **không** lưu idempotency | không |

`expected_version` cũ → `VERSION_CONFLICT`. Handler chỉ nhận command G02 (session.*); command khác trả `CAPABILITY_UNSUPPORTED`.

## 4. Durable event

* Append trong cùng transaction với mutation; sequence = `MAX(sequence)+1` theo session, `UNIQUE(session_id, sequence)`.
* Event envelope: `event_id`, `kind`, `schema_version`, `session_id`, `sequence`, `occurred_at`, `correlation_id`, `causation_id`, `durability`, `payload`.
* `EventStore::read_after(session, after_sequence, limit)` cho replay/cursor; consumer dedup theo sequence (projection `apply` trả `false` cho bản lặp).
* `EventBus` publish **sau commit**, bounded buffer; subscriber chậm tăng `lagged_count` thay vì chặn writer; không tuyên bố exactly-once.
* Event kind G02: `session.created/started/paused/resumed/completed/cancelled/archived/forked`, `turn.created`, `task.created`, `agent.created`, `artifact.created`, `recovery.started`.

## 5. Turn/task/agent state (chuẩn bị G03)

`agent/wind-agent/src/domain/state.rs` định nghĩa đủ `TurnState`, `TurnPhase`, `TaskState`, `AgentState`; bảng `turns/tasks/agents/agent_runs` persist chúng. G02 chỉ tạo fixture — không có scheduler, không gọi model/tool.

## 6. Snapshot/projection

* `SnapshotService::create_snapshot`: dựng projection từ authority + events, ghi file `.wind/snapshots/sessions/<session>/<snp>.json`, metadata + checksum trong transaction.
* `load_latest`: verify `snapshot_version`, `schema_version`, file tồn tại, sha256 khớp, payload khớp metadata. Snapshot hỏng → `Rejected` + log, **không** làm mất session.
* `projection`: dùng snapshot hợp lệ + replay event sau cursor, dedup theo sequence; snapshot hỏng/thiếu → rebuild từ authority (`rebuilt_from_authority = true`).

## 7. Workspace authority

`runtime/workspace/wind-workspace` canonicalize root trước khi đăng ký (`WorkspaceRepository.find_by_root`), workspace thuộc một principal; principal local derive từ host, không lấy từ payload. Storage root resolve từ config sau khi workspace đã resolve — cwd ngẫu nhiên không thành authority (G02-01).

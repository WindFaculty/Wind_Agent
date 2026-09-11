# G02 final verdict

```text
G02 — DURABLE RUNTIME
=====================

Storage Bootstrap       PASS
Migration               PASS
Authority Schema        PASS
Session Lifecycle       PASS
Command Idempotency     PASS
State/Event Atomicity   PASS
Event Sequence          PASS
Event Replay            PASS
Artifact Integrity      PASS
Snapshot Recovery       PASS
Crash Recovery          PASS
Backup/Restore          PASS
Windows Verification    PASS
Regression              PASS

Critical invariants:
State corruption        NONE
Duplicate mutation      NONE
Duplicate sequence      NONE
Unrecoverable session   NONE

FINAL VERDICT:
READY_FOR_G03

Blocking issues:
- none

Evidence:
- commit: 4459913 (G01 baseline) + G02 working tree
- CI run: .github/workflows/ci.yml jobs ci-g02-storage, ci-g02-runtime,
  ci-g02-artifacts, ci-g02-e2e, ci-g02-recovery (Windows runners)
- test report: docs/development/phase-01/g02/g02-test-report.md
  (184 passed / 0 failed; cargo test --workspace --locked --all-features)
- crash report: apps/cli/tests/crash_recovery.rs (A1-A4, B1-B3, single writer)
- migration report: crates/wind-storage/tests/migrations.rs (fixture v1 → v2)
- demo report: evidence/g02/demo.json (20 bước, 30/30 check PASS)
- raw evidence: evidence/g02/{run.json,test-run.txt,demo-run.txt}
```

## Diễn giải gate (G02 §34)

| Gate | Bằng chứng trực tiếp |
|---|---|
| Crash trước commit → all-or-nothing | `a1/a2/a3` — 0 session, 0 event sau reopen |
| Crash sau commit → state/event tồn tại | `a4_*` — state + event + receipt đọc lại; retry duplicate |
| Retry command → không mutation thứ hai | `g02_command_idempotency_same_key_same_payload`, `a4` retry, CLI `[dup]` |
| Event sequence không duplicate | UNIQUE(session_id, sequence) + `sequence_is_monotonic_without_duplicates`, `count_duplicate_sequences == 0` |
| Artifact metadata không trỏ file chưa xong | commit order (metadata cuối) + `b1/b2/b3` + `scanner_protects_an_active_finalize` |
| Corrupted snapshot không mất authority | `g02_snapshot_accelerates_and_survives_corruption` |
| Schema fixture cũ → migration | `previous_version_fixture_upgrades_and_keeps_history` |
| Restart phục hồi session/history | `g02_scenario_01_durable_session_survives_restart`, demo bước 7–9 |
| Recovery không cần Python | không dependency Python; toàn bộ suite chạy offline |

## Điều kiện chuyển G03

Contract đã ổn định và bàn giao: session authority, turn persistence, command envelope,
command idempotency, durable event, event sequence, event replay, artifact store,
snapshot/recovery, storage transaction, runtime bootstrap (xem
[session-runtime](../../../architecture/session-runtime.md), [storage](../../../architecture/storage.md),
[recovery](../../../architecture/recovery.md)).

G03 được phép thêm `model_requests`, `model_usage`, stream state nhưng phải giữ
state+event atomicity, session sequence, idempotency, single authority và recovery.

## Ghi chú phạm vi

`task_attempt`, `agent_run`, `TurnPhase`, task/agent state đã có schema + state model
nhưng chưa có scheduler/agent loop — đúng phạm vi G02 (§2.2). Các gate cần tool/model
thật (T09 đầy đủ, effect UNKNOWN reconciliation) thuộc G03/G04.

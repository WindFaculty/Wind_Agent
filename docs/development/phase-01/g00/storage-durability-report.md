# Storage Durability & Artifact Atomicity Report — G00-05

Trạng thái: **PASS**. Ngày chạy: 2026-09-11 (máy chuẩn A). Nguồn chi tiết: [SP-03](../../architecture/spikes/SP-03-sqlite-durability.md), [SP-04](../../architecture/spikes/SP-04-artifact-atomic-write.md), [ADR-003](../../adr/ADR-003-state-event-idempotency.md), [ADR-004](../../adr/ADR-004-sqlite-durability-and-writer.md), [ADR-005](../../adr/ADR-005-filesystem-artifact.md).

## 1. SQLite (SP-03 — 7/7 PASS)

Cấu hình: WAL, `foreign_keys=ON`, `busy_timeout`, `synchronous=NORMAL`; SQLite 3.45.0 bundled. Evidence: `spikes/SP-03-sqlite/evidence/run.json`.

| Case | Nội dung | Kết quả | Đo được |
|---|---|---|---|
| T1_COMMIT_REOPEN | state+event cùng transaction, còn nguyên sau reopen | PASS | `sessions=1 events=1 committed_version=1` |
| T2_CRASH_MID_TX | kill trước commit | PASS | marker reached; `sessions=0 events=0`, integrity ok, re-insert ok |
| T3_CRASH_AFTER_COMMIT | kill ngay sau commit | PASS | `sessions=1 events=1`, integrity ok, duplicate rejected |
| T4_IDEMPOTENCY | replay + payload mismatch + scope khác | PASS | `replay=true conflict_rejected=true other_scope_ok=true` |
| T5_CONCURRENT_READER | reader đồng thời khi writer chạy | PASS | `reads=830 errors=0` |
| T6_SEQUENCE_MONOTONIC | sequence đơn điệu/duy nhất theo session | PASS | `min=1 max=50 distinct=50 duplicate_rejected=true` |
| T7_SYNC_PROFILE | NORMAL vs FULL | PASS | `NORMAL=9ms FULL=65ms (7.22x)` |

Crash matrix g00.md A/B/C/D: A (trước transaction)/B (giữa state/event)/C (trước commit) → cả state và event **không** commit (T2); D (ngay sau commit) → cả hai tồn tại (T3). Không quan sát `state exists/event missing`.

## 2. Artifact (SP-04 — 7/7 PASS)

Flow: write temp → flush → rename/finalize → metadata commit; scanner có inflight marker + grace. Evidence: `spikes/SP-04-artifact/evidence/run.json`.

| Case | Nội dung | Kết quả | Đo được |
|---|---|---|---|
| T1_HAPPY_PATH | finalize + metadata resolve | PASS | `final=true hash_ok=true metadata=1` |
| T2_MID_WRITE_CRASH | crash giữa write | PASS | temp còn, final chưa, metadata=0, không dọn sớm |
| T3_BEFORE_RENAME_CRASH | crash trước rename | PASS | như trên; dọn muộn an toàn |
| T4_AFTER_RENAME_CRASH | crash sau rename | PASS | final tồn tại; quarantine non-empty |
| T5_CONCURRENT_SCANNER | scanner chạy khi đang commit | PASS | `protected_seen=true active_touched=false` |
| T6_METADATA_RESOLVES | metadata không trỏ file chưa finalize | PASS | `unresolved=0 hash_mismatches=0` |
| T7_ORPHAN_LEDGER | orphan reconciliation | PASS | `resolved_orphan_rows=3` |

## 3. Kết luận và giới hạn

- State/event atomic; crash/reopen deterministic; artifact chỉ được tham chiếu sau finalize; orphan phát hiện/reconcile được.
- **Giới hạn**: T7 chỉ đo process-crash; **power-loss durability chưa đo** → G02 phải chốt profile `synchronous` theo yêu cầu sản phẩm (NORMAL vs FULL trade-off đã đo 7.22x).
- Inflight marker bắt buộc (grace mtime đơn thuần không đủ — T2/T3); cần thêm process start time để tránh PID reuse (G02).
- Không cho phép: metadata trỏ file chưa hoàn tất; state đổi nhưng durable event mất.

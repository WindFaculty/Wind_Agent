# G02 test report

- Ngày chạy: 2026-09-11
- Môi trường: Windows 11 (10.0.26200), x86_64; rustc 1.97.1; cargo 1.97.1; SQLite bundled (rusqlite 0.31)
- Commit: `4459913` (baseline G01) + G02 working tree
- Kết quả tổng: **184 passed / 0 failed** (`cargo test --workspace --locked --all-features`), clippy `-D warnings` sạch, demo 20 bước **30/30 check PASS**
- Evidence: [evidence/g02/run.json](../../../../evidence/g02/run.json), `test-run.txt`, `demo.json`, `demo-run.txt`

## 1. Map G02-T01..T20 (kế hoạch G02 §12) → test thực tế

| Case | Nội dung | Test | Kết quả |
|---|---|---|---|
| G02-T01 | DB mới: migration version/checksum + pragma | `wind-storage/tests/migrations.rs::fresh_database_reaches_head_with_checksums`, `sqlite_bootstrap.rs::t02`, `t08` | PASS |
| G02-T02 | Fixture cũ nâng cấp; checksum sai bị dừng | `migrations.rs::previous_version_fixture_upgrades_and_keeps_history`, `tampered_checksum_stops_startup`, `unknown_migration_state_fails_closed` | PASS |
| G02-T03 | Hai runtime cùng storage root | `sqlite_bootstrap.rs::t06`, `crash_recovery.rs::second_process_is_busy_while_writer_owns_root` | PASS |
| G02-T04 | Kill trước COMMIT | `crash_recovery.rs::a1/a2/a3` | PASS |
| G02-T05 | Kill sau COMMIT trước response → retry nhận receipt | `crash_recovery.rs::a4_crash_after_commit...`, `a4_lifecycle...` | PASS |
| G02-T06 | Lặp command cùng key/hash | `durable_runtime.rs::g02_command_idempotency_same_key_same_payload`, CLI `session_cli.rs` | PASS |
| G02-T07 | Cùng key khác hash / expected version cũ | `g02_command_idempotency_same_key_different_payload_conflicts`, `g02_expected_version_conflict_is_reported` | PASS |
| G02-T08 | Hai mutation nonterminal đồng thời | DB-level: partial UNIQUE `turns_one_nonterminal_idx` (`migrations.rs::previous_version_fixture...`), `g02_complete_requires_no_nonterminal_turn`. `turn.submit` command thuộc G03 | PASS (scope G02) |
| G02-T09 | Task COMPLETED không có PASS | Ngoài phạm vi G02 (task transition là G03/G04); state model + cột đã persist | N/A (deferred) |
| G02-T10 | Cancel session rồi resume | `durable_runtime.rs::g02_session_lifecycle_matrix_and_invalid_transitions` | PASS |
| G02-T11 | Fork có history/pending state | `g02_fork_creates_new_id_and_leaves_source_unchanged` | PASS |
| G02-T12 | Subscriber chậm/lặp/reconnect | `wind-event-runtime/tests/event_sequence.rs` (lag, dup, cursor) | PASS |
| G02-T13 | Replay nhiều lần → cùng projection | `g02_event_cursor_replay_and_dedup`, `g02_snapshot_accelerates_and_survives_corruption` | PASS |
| G02-T14 | Artifact crash trước/sau rename/DB commit | `crash_recovery.rs::b1/b2/b3`, `wind-artifacts/tests/atomic_write.rs` | PASS |
| G02-T15 | Snapshot sai checksum/version | `g02_snapshot_accelerates_and_survives_corruption` (checksum); version guard trong `SnapshotService::validate` | PASS |
| G02-T16 | Backup khi có WAL commit; restore root riêng | `g02_backup_restore_roundtrip`, CLI `cli_artifact_and_backup_roundtrip` | PASS |
| G02-T17 | DB busy / queue full | `transactions.rs::external_write_lock_surfaces_busy_not_hang`, `writer_queue_timeout_is_bounded`. Disk-full chưa inject | PASS (một phần) |
| G02-T18 | Scope/principal thay đổi | `durable_runtime.rs::g02_vertical_slice_rejects_unknown_workspace`, `wind-workspace` principal-scoped tests; thu hồi quyền cấp thời gian thực thuộc G04 | PASS (scope G02) |
| G02-T19 | Restart ở nonterminal fixture | `g02_recovery_marks_nonterminal_work_and_preserves_state` | PASS |
| G02-T20 | Không cài Python/provider | toàn bộ suite chạy không cần Python/credentials | PASS |

## 2. Crash injection (G02 §20)

`apps/cli/tests/crash_recovery.rs` (9/9 PASS), helper `wind-crash-helper` đặt `WIND_FAULT_POINT` rồi `process::abort()`:

| Group | Case | Kỳ vọng | Kết quả |
|---|---|---|---|
| A1 | before BEGIN | no mutation / no event | PASS |
| A2 | after mutation trước event | rollback state, no event | PASS |
| A3 | after event trước COMMIT | rollback cả hai | PASS |
| A4 | after COMMIT trước response | state+event tồn tại; retry = duplicate | PASS |
| A4b | lifecycle after COMMIT / after mutation | state cuối cùng commit; mutation dở bị rollback | PASS |
| B1 | after temp create | scanner dọn an toàn | PASS |
| B2 | after write trước rename | temp removed, không metadata | PASS |
| B3 | after rename trước metadata | quarantine, không mất bytes, ledger resolved | PASS |
| C | corrupted snapshot | snapshot rejected, authority còn nguyên | PASS (`g02_snapshot_accelerates_and_survives_corruption`) |
| D | restart ở CREATED/ACTIVE/PAUSED/CANCELLED/ARCHIVED | state đúng commit cuối | PASS (`g02_scenario_01`, lifecycle matrix, recovery hold) |

## 3. Lớp kiểm chứng (G02 §21)

* **Unit/contract**: transition table, payload validation, fingerprint, envelope, checksum (`wind-domain`, `wind-contracts`, `wind-storage`).
* **Component/integration**: SQLite thật + filesystem thật (`wind-storage`, `wind-app`, `wind-artifacts`, `wind-event-runtime`).
* **E2E**: `apps/cli/tests/session_cli.rs` + `scripts/g02-demo.ps1`.
* **Recovery/chaos**: `crash_recovery.rs`, busy/queue/reader concurrency.

## 4. Điểm chưa phủ (ghi nhận trung thực)

* Disk-full và >4GB artifact chưa inject.
* Power-loss thực tế chưa test; chỉ profile `storage.durability = "full"` hứa hẹn mức đó.
* Revocation quyền cấp thời gian thực lúc resume thuộc G04.
* `turn.submit`/task verification (T08/T09 đầy đủ) thuộc G03/G04.

# WA00.P3 — Acceptance matrix S01–S16 (baseline)

Revision: `8bf74d5`. Ngày: 2026-09-17. Nguồn scenario: target-v1 README §6 (nguồn §23).
Runner đã chạy trong P3: `logs/suite-*.log` (437 test thực thi, `logs/p3-executed-tests.txt`); full workspace ở P2 (`20260917T152517Z-8bf74d5/logs/cargo-test-workspace-rerun.log`, 1021 passed).
Fault harness: `scripts/wa00-fault-harness.ps1` → report `fixtures/fault-harness-report.json`.

Trạng thái: **PASS** = test thật đã chạy và assert đúng; **PARTIAL** = một phần scenario có bằng chứng, phần còn lại UNKNOWN/NOT_RUN; **FAIL** = hành vi vi phạm claim; **NOT_RUN** = chưa có subsystem/harness.

| ID | Scenario | Owner | Test/harness hiện có (đã chạy) | Kết quả | Bằng chứng |
|---|---|---|---|---|---|
| S01 | Submit mất response, giữ logical request | WA01 | Router: `client_that_loses_the_submit_response_reconnects_by_idempotency`, `idempotent_submit_replays_without_a_second_attempt`; host: `crash_recovery::a4_crash_after_commit_persists_state_and_retry_is_duplicate`; harness `lost-submit` | **PARTIAL** | Router PASS (`suite-router.log`). Host: logical request giữ nguyên (1 turn, event `model.request.interrupted`), nhưng retry cùng idempotency key **fail exit 70** vì turn bị `RECOVERY_HOLD` và không có verb CLI để clear → finding F-P3-1 |
| S02 | Host chết, router hoàn tất, tool không chạy lại | WA01 | `tool_pipeline::crash_after_dispatch_becomes_outcome_unknown_without_replay`; `e2e_07_crash_after_dispatch_is_reconciled_without_replay`; `p33 ac10_crash_safety_and_idempotency`; router `restart_while_streaming_marks_unknown_and_interrupts`; `router_phase7_multiprocess::{router_restart_recovers_a_committed_in_flight_request, clients_survive_a_router_kill_and_restart}`; harness `restart-host` | **PASS** | `suite-adapters-core.log`, `suite-runtime-loop.log`, `suite-router.log`, `suite-cli-recovery.log`; harness: `unknown_operations=1`, file user sửa không bị replay. Gap ghi nhận: chưa có test 2 process "host chết trong khi router hoàn tất" (interleaving cụ thể) — xem claim-evidence C2 |
| S03 | UI crash, snapshot/cursor reconnect | WA03 | `session_recovery::valid_snapshot_accelerates_and_corruption_rebuilds_from_authority`; `event_sequence::cursor_replay_returns_only_missed_events`; harness `replay-stream` | **PARTIAL** | Durable snapshot + cursor PASS; UI/desktop reconnect NOT_RUN (chưa có desktop, WA03) |
| S04 | Worker hết lease trả muộn | WA04 | — | **NOT_RUN** | Chưa có delegation/worker subsystem |
| S05 | Hai worker sửa cùng resource | WA04 | — | **NOT_RUN** | Chưa có delegation/worktree/lock |
| S06 | File ngoài agent đổi làm stale evidence | WA01 | `p21_mutation_gate::stale_l1_evidence_never_dispatches_a_mutation`, `a_failed_read_leaves_freshness_unknown`; `tool_pipeline::e2e_08_user_edits_win_over_a_stale_patch`; `context_pack::{stale_evidence_can_never_be_packed_after_revalidation, restart_revalidation_invalidates_stale_working_set_entries}`; `evidence_foundation::stale_hash_marks_evidence_stale`; harness `stale-file` | **PASS** | `suite-adapters-core.log`, `suite-context.log`; harness: user edit được giữ nguyên, run thứ hai exit 70, không ghi đè |
| S07 | Engine reload/crash sau command | WA07 | — | **NOT_RUN** | Chưa có engine subsystem |
| S08 | Capture crash, segment còn đọc được | WA06 | — | **NOT_RUN** | Chưa có capture subsystem |
| S09 | Tool stream thiếu/lặp | WA01 | `router_phase7_integration::truncated_tool_call_stream_is_terminal_interrupted`; `router_contract::reconnect_resumes_from_after_seq_without_a_new_attempt`; `wind-model stream_invariants::{successful_stream_has_exactly_one_terminal_outcome, post_commitment_failure_has_exactly_one_terminal_outcome, reasoning_only_response_stays_uncommitted}`; `completion::truncated_output_is_not_a_final_answer`; harness `replay-stream` | **PASS** | `suite-router.log`, `suite-model.log`, `suite-agent.log`; harness cursor `--after 2` trả đúng 5/7 event |
| S10 | Skill đòi quyền ngoài grant | WA08 | — | **NOT_RUN** | Chưa có memory/skills/grants |
| S11 | Memory mâu thuẫn source mới | WA08 | — | **NOT_RUN** | Chưa có memory subsystem |
| S12 | Candidate ghi stable/grader bị OS chặn | WA09 | — | **NOT_RUN** (đúng gate P3) | Chưa có evolution/beta subsystem; không ép triển khai |
| S13 | Promote đúng digest, rollback/schema | WA09 | — | **NOT_RUN** (đúng gate P3) | Chưa có promotion subsystem |
| S14 | Restore với external effect unknown | WA10 | `durable_runtime::g02_backup_restore_roundtrip`; `session_cli::cli_artifact_and_backup_roundtrip` (P2 full) | **PARTIAL** | DB + artifact roundtrip PASS; external effect (engine/process/tool ngoài workspace) chưa có semantics — UNKNOWN, owner WA10 |
| S15 | Hết budget/disk/quota có lý do hữu hạn | WA04/WA06/WA01 | `per_key_attempt_budget_stops_an_unstable_provider`; `no_budget_for_cooldown_reports_rate_limit_exhausted`; `quota_wait_without_viable_budget_expires_without_an_attempt`; `pre_commitment_failure_retries_within_budget`; `provider_reliability::routing_budget_bounds_total_attempts`; `model_access_policy::cost11_skipped_paid_candidates_do_not_consume_attempt_budget`; `execution::budget::tests::attempts_are_numbered_until_the_budget_is_spent`; `output_budget_is_rejected_before_dispatch`; `minimum_sufficient_context_respects_the_section_budget` | **PARTIAL** | Attempt/token/cost/quota PASS; **disk quota chưa có test** — UNKNOWN |
| S16 | Compaction giữ goal/grants/versions | WA04 | `context_pack::tool_call_result_pairing_survives_compaction`; `context_builder::tests::pack_survives_history_truncation_and_stays_in_the_system_message`; `working_set_store` snapshot-version tests | **PARTIAL** | Tool pairing/budget/version PASS; goal/grants thuộc delegation (WA04) — NOT_RUN |

## Ghi chú runner (T4)

- Mọi test trong bảng nằm trong target đã đăng ký `cargo metadata` (P1 inventory §1) và **đã thực sự chạy** trong P2/P3 logs (không có test file rời).
- `tests/architecture/*.rs` được đăng ký qua `[[test]] path` của `crates/wind-architecture-tests/Cargo.toml` — runner discovery đúng.
- 2 live-provider test `#[ignore]` (g03_live_smoke, router_live_smoke) → NOT_RUN, không tính pass.
- Harness mới `scripts/wa00-fault-harness.ps1` (deterministic `WIND_FAULT_POINT`, không sleep ngẫu nhiên) tái dùng được ở WA01; report JSON tự assert.

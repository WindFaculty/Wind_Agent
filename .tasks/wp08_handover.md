# WP08 — Handover: Tự Chạy Theo Lịch Và Phục Hồi Nhiệm Vụ Dài

## 1. Định Danh
- **Task ID**: `WP08-DURABLE-SCHEDULE-RECOVERY`
- **Milestone**: `M3 — Tự chạy theo lịch và phục hồi nhiệm vụ dài`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (không đổi dependency, `Cargo.lock` không đổi do WP08).
- **Acceptance**: `AC06`, `AC18`; Product Plan §4.4, §5.1, §5.2, §WP08 (dòng 507–519), §10.

## 2. Phạm Vi & Kiến Trúc
Module mới: `runtime/wind-runtime/src/schedule/` (đúng một trong các vị trí §3 đề xuất), công khai qua `wind_runtime::schedule`.

```text
job.rs         ScheduledJob, TriggerSpec, MissedRunPolicy, JobKind,
               BudgetCeiling, OccurrenceRecord/Status, ScheduleId
ledger.rs      ScheduleLedger trait + MemoryScheduleLedger + DurableScheduleLedger
engine.rs      ScheduleEngine: dedupe occurrence, missed-run policy, session gating
admission.rs   WorkerAdmission: worker slot 2–3 active / 3–5 slots, fair FIFO, quota wait
checkpoint.rs  WorkflowCheckpoint + CheckpointLedger + run_checkpointed_workflow
error.rs       ScheduleError
mod.rs         re-exports tường minh (không glob)
```

Lý do đặt ở composition root: `course` (WP07) đã là workflow trong `wind-runtime`; module chỉ giữ *policy* (không tự điều khiển desktop, không gọi provider, không ghi media). Không có dependency mới, không import `rusqlite`/`tokio`/`reqwest` nên không vi phạm `forbidden_imports`/`dependency_direction`.

## 3. Hành Vi Trước → Sau
- **Trước**: chưa có lịch bền vững, occurrence dedupe, missed-run policy, session gating, fair queue quota hay checkpoint/resume.
- **Sau**:
  1. **Durable schedule/occurrence (AC18)**: `ScheduledJob` mang `trigger_spec`, `timezone` mặc định `Asia/Ho_Chi_Minh`, `missed_run_policy`, `permissions_scope`, `budget_ceiling`, `enabled`, `next_run_at_ms`, `last_run_at_ms`. Occurrence dedupe theo khóa `(schedule_id, scheduled_occurrence_utc_ms)`; ledger bền vững thay thế file nguyên tử (`write_atomic`) sau mỗi mutation → restart không tạo task trùng.
  2. **Missed-run policy**: `RunLatestOnce` chỉ dispatch occurrence mới nhất, đánh dấu `Missed` các chu kỳ cũ; `SkipAllMissed` đánh dấu tất cả `Missed` và lên `next_run_at` kế tiếp.
  3. **Session check (AC18)**: `SessionAvailability` + `JobKind`; job `InteractiveGui` khi desktop khóa → `WaitingInteractiveSession`, không có `task_id` (không fake success); `Headless` vẫn chạy. Occurrence bị park được retry khi session mở lại.
  4. **Fair queue / quota (AC06)**: `WorkerAdmission` giới hạn active/slots, hàng đợi FIFO công bằng; `quota_wait` (429/quota) nhả slot và chuyển `WaitingQuota` kèm `retry_at`, lập tức cấp slot cho task kế tiếp → không khóa nghẽn queue.
  5. **Checkpoint/resume**: `run_checkpointed_workflow` ghi checkpoint sau mỗi stage; lỗi stage không ghi checkpoint; recovery đọc checkpoint cuối (sequence 2) và chỉ chạy stage còn thiếu, sinh deliverable.

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc (full/partial)**: `WindAgent_Product_Plan_eea879a_v1.md` (§4.4, §5.1, §5.2, §WP08, §10); `tests/architecture/*`; `platform/wind-platform/src/database/*`, `filesystem/atomic.rs`; `runtime/wind-runtime/{Cargo.toml,src/lib.rs,src/course/*}`; `tests/system/wp07_course_pilot.rs`; `runtime/wind-runtime/tests/durable_runtime.rs`; `adapters/wind-adapters/Cargo.toml`; `apps/cli/src/deps.rs`.
- **Thêm mới**:
  - `runtime/wind-runtime/src/schedule/{mod,job,error,ledger,engine,admission,checkpoint}.rs`
  - `tests/system/wp08_schedule_recovery.rs`
  - `.tasks/wp08_handover.md`
- **Sửa**: `runtime/wind-runtime/src/lib.rs` (thêm `pub mod schedule;`), `runtime/wind-runtime/Cargo.toml` (đăng ký test target `wp08_schedule_recovery`).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows, `rust-toolchain` workspace, `--locked`, không cần credential/API trả phí.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check -p wind-runtime --locked` | PASS, 0 warning | compile 1.53s |
| `cargo test -p wind-runtime --test wp08_schedule_recovery --locked` | **5 passed / 0 failed** | 0.02s |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** (7 suite, gồm file_size/forbidden_imports/module_boundaries/public_surface/dependency_direction/cyclic/ai_navigation) | |
| `cargo check --workspace --locked` | PASS, sạch | |

5 kịch bản hệ thống:
1. `test_ac18_schedule_occurrence_deduplication_on_restart`
2. `test_ac18_missed_run_policy_handling`
3. `test_ac18_interactive_job_parks_on_locked_session`
4. `test_ac06_fair_queue_quota_waiting_releases_worker_slot`
5. `test_durable_checkpoint_resume_across_simulated_crash`

## 6. Bằng Chứng & Artifact
- Test 1 reopen `DurableScheduleLedger` từ cùng file JSON sau "restart" → đúng 1 occurrence/1 task; ghi trực tiếp cùng khóa trả `OccurrenceInsert::Duplicate`.
- Test 5 reopen `DurableCheckpointLedger` sau crash → `resumed_from_sequence=2`, `checkpoints_created=1`, `deliverable=Some("final-render")`.
- File-size toàn bộ file mới ≤ 324 LOC (ngưỡng healthy ≤ 400), nợ kiến trúc = 0.

## 7. Giới Hạn / Unknown
- Ledger bền vững là JSON thay-thế-nguyên-tử (task cho phép "SQLite hoặc store bền vững"); chưa phải bảng SQLite/migration. Nếu cần SQL thật, chuyển `ScheduleLedger`/`CheckpointLedger` sang repository trong `wind-adapters` + migration `0007` mà không đổi engine/tests.
- Trigger hiện hỗ trợ `Interval` và `Once`; chưa có cron/calendar timezone DST (timezone lưu metadata, occurrence tính bằng UTC ms).
- Budget ceiling được mang theo pre-grant và có `BudgetCeiling::within`; engine chưa tự chặn theo spend vì chưa có nguồn spend thật (thuộc ledger ngân sách).
- Chưa có watcher OS (Windows Task Scheduler/login) đánh thức host; module mới là host ledger owner tạo task.

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD (không gọi API/model/network).
- **Rollback**: xóa `runtime/wind-runtime/src/schedule/`, `tests/system/wp08_schedule_recovery.rs`, revert `pub mod schedule;` trong `lib.rs` và block `[[test]] wp08_schedule_recovery` trong `Cargo.toml`.
- **Next dependency**: WP11 dùng scheduler WP08 cho unattended; tích hợp OS wake/sleep policy + migration SQLite nếu cần truy vấn occurrence theo bảng.

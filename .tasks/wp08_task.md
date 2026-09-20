# WP08 — Tự Chạy Theo Lịch Và Phục Hồi Nhiệm Vụ Dài (Milestone M3)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP08-DURABLE-SCHEDULE-RECOVERY`
- **Milestone**: `M3 — Tự chạy theo lịch và phục hồi nhiệm vụ dài`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §4.4, §5.1, §5.2, §WP08 (dòng 507–519), §10 (`AC06`, `AC18`).
  - Crate `capabilities/agent/wind-agent`: `scheduler`, `recovery`, `tasks`, `domain`.
  - Crate `apps/desktop` / `apps/host`: Durable task lifecycle & Mission submission.

---

## 2. Mục Tiêu Cốt Lõi
Xây dựng cơ chế lập lịch bền vững và phục hồi nhiệm vụ dài hạn:
1. **Durable Schedule, Occurrence & Missed-run Policy (§5.2, AC18)**:
   - Schema `ScheduledJob`: `id`, `name`, `workflow_target`, `trigger_spec`, `timezone` (mặc định `Asia/Ho_Chi_Minh`), `missed_run_policy` (`RunLatestOnce`, `SkipAllMissed`), `permissions_scope`, `budget_ceiling`, `enabled`.
   - Bảng theo dõi Occurrence: Dedupe bằng `(schedule_id, scheduled_occurrence_utc)` đảm bảo khởi động lại máy/host không tạo task trùng lặp.
   - Tính toán `next_run_at`, `last_run_at`, và quản lý bật/tắt/sửa lịch từ app.
2. **Phân Loại Job, Locked Session & Resource Admission (§5.1, AC18, AC06)**:
   - Phân loại `JobKind`: `Headless`, `InteractiveGui`, `GpuHeavy`.
   - Cơ chế Session Check: Khi máy đang bị khóa màn hình / không có interactive session:
     - Job `InteractiveGui` phải chuyển sang trạng thái `WaitingInteractiveSession` / `Parked`, tuyệt đối không giả vờ click thành công.
     - Job `Headless` (build, code analysis, headless render) được phép tiếp tục chạy nền.
   - Resource Admission & Fair Queue (AC06):
     - Giới hạn 2–3 active tasks, 3–5 worker slots toàn máy.
     - Khi một task gặp lỗi 429 hoặc chờ quota/rate limit: task chuyển sang trạng thái `WaitingQuota` có thời gian retry rõ ràng, **giải phóng worker slot** để các task khác trong hàng đợi tiếp tục chạy (không khóa nghẽn cả queue).
3. **Checkpoint Bền Vững & Phục Hồi Sau Gián Đoạn**:
   - Lưu `WorkflowCheckpoint` sau mỗi giai đoạn/bước quan trọng (chapter, tool execution, asset generation) kèm state digest và deliverable artifacts.
   - Khả năng `Resume`: Sau khi host khởi động lại hoặc sau khi mất mạng / hết quota, hệ thống đọc lại checkpoint cuối cùng, revalidate trạng thái và tiếp tục hoàn thành deliverable mà không làm lại từ đầu.
4. **Pre-grant Scope & Ngân Sách An Toàn**:
   - Scheduled job mang theo `spend_ceiling` và danh mục quyền định sẵn để tự chạy hoàn chỉnh mà không cần người dùng xác nhận từng bước.
   - Dừng có lý do rõ ràng khi vượt quá ngân sách hoặc yêu cầu hành động ngoài phạm vi.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Module đề xuất**:
  - `capabilities/agent/wind-agent/src/scheduler/` hoặc `runtime/wind-runtime/src/schedule/` hoặc `apps/host/src/schedule/`:
    - `job.rs`: Định nghĩa `ScheduledJob`, `OccurrenceRecord`, `MissedRunPolicy`, `JobKind`, `JobSessionState`.
    - `ledger.rs` / `store.rs`: Lưu trữ trạng thái lịch và occurrences vào SQLite hoặc store bền vững.
    - `admission.rs`: Điều phối worker slots, locked session parking, và fair queue giải phóng slot khi chờ quota (AC06).
    - `checkpoint.rs`: Lưu/khôi phục checkpoint nhiệm vụ dài.
- **Giới hạn kiến trúc**:
  - File `.rs` mới $\le 1000$ LOC.
  - Không đặt tên file theo danh sách cấm (`types.rs`, `utils.rs`, `helper.rs`, v.v.).
  - Giữ nợ kiến trúc = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp08_schedule_recovery.rs`)
Đăng ký test target `wp08_schedule_recovery` trong `runtime/wind-runtime/Cargo.toml` (hoặc crate thích hợp) gồm 5 kịch bản:
1. `test_ac18_schedule_occurrence_deduplication_on_restart`:
   - Tạo schedule, trigger một occurrence tại timestamp $T_1$.
   - Giả lập host restart / reboot và quét lại lịch tại $T_1$: hệ thống nhận diện occurrence đã ghi nhận, không tạo task trùng lặp.
2. `test_ac18_missed_run_policy_handling`:
   - Giả lập hệ thống offline qua 3 chu kỳ lịch.
   - Khi online trở lại: với policy `RunLatestOnce`, chỉ duy nhất 1 occurrence mới nhất được dispatch; với `SkipAllMissed`, tất cả các chu kỳ cũ được đánh dấu missed và lên lịch `next_run_at`.
3. `test_ac18_interactive_job_parks_on_locked_session`:
   - Interactive GUI job phát hiện session lock -> chuyển sang `WaitingInteractiveSession`, không fake success.
   - Headless job cùng thời điểm vẫn tiếp tục thực thi bình thường.
4. `test_ac06_fair_queue_quota_waiting_releases_worker_slot`:
   - Chạy đồng thời nhiều tasks; task 1 nhận tín hiệu 429 / chờ quota.
   - Task 1 nhả worker slot, chuyển sang `WaitingQuota`. Task 2 và 3 trong queue lập tức nhận slot và hoàn thành nhiệm vụ.
5. `test_durable_checkpoint_resume_across_simulated_crash`:
   - Một workflow dài nhiều bước chạy qua các checkpoint 1, 2, 3.
   - Giả lập crash sau checkpoint 2; kích hoạt phục hồi: workflow resume từ checkpoint 2, hoàn tất checkpoint 3 và sinh deliverable chính xác.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-runtime --test wp08_schedule_recovery --locked` đạt 5/5 PASS.
- `cargo test -p wind-architecture-tests --locked` đạt 100% PASS.
- Tạo biên bản bàn giao `.tasks/wp08_handover.md`.

# TASK SPECIFICATION: WP01 — Nền làm việc stable/beta và artifact trust tối thiểu

## 1. Thông tin nhiệm vụ
- **Task ID**: WP01-STABLE-BETA-TRUST
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (Mục 5.3, Mục 8 WP01, và PLAN_DELTAS.md từ WP00).

## 2. Mục tiêu
Thiết lập và hoàn thiện cơ chế cách ly vận hành giữa kênh **Stable** và kênh **Beta**, đồng thời hoàn thiện cơ chế kiểm tra toàn vẹn (artifact trust & launch verification) tối thiểu để phát triển tiếp các phase sau mà không làm hỏng app đang dùng hay dữ liệu phim.

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **Không sửa/xóa các file user documentation hiện có**.
2. **Tận dụng tối đa các primitives đã có trong `wind-platform::isolation`, `wind-platform::backup`, `wind-evaluation`**: Không tự ý tạo thêm crate lớn mới nếu owner hiện tại đã rõ ràng.
3. **Khóa ghi nhãn Baseline**: Baseline từ `eea879a` phải được ghi là **"technical baseline"**, KHÔNG ghi "stable product ready" (vì app GUI chưa xong theo FND-02). Ghi nhận rõ khoảng cách provenance (campaign cũ chạy trên `219a365`).
4. **Không log API key/secret vào git/báo cáo**.
5. Đảm bảo chạy `cargo check` và `cargo test` pass 100% trước khi bàn giao.

## 4. Các yêu cầu kỹ thuật chi tiết

### Yêu cầu 1: Manifest & Baseline Release Directory
- Triển khai/mở rộng manifest mô tả baseline release:
  - Commit SHA: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`.
  - Release classification: `technical_baseline`.
  - SHA mismatch disclosure: Cảnh báo `219a365` là parent commit, không dùng evidence cũ cho `eea879a`.
  - Digest tính trên các executable cốt lõi (`wind-host`, `wind-cli`, `wind-supervisor`).
  - Đường dẫn release directory bất biến (read-only per contract/ACL).

### Yêu cầu 2: Tách biệt môi trường Stable vs Beta
- Cấu hình và ràng buộc phân tách không gian tên giữa 2 kênh:
  - **Worktrees**: Source của Beta nằm ở worktree riêng biệt, không chạm vào working tree chính.
  - **Data roots & Artifact roots**: Thư mục dữ liệu và artifact tách biệt (ví dụ: `.wind/stable/` vs `.wind/beta/`).
  - **IPC endpoints**: Endpoint named pipe riêng (ví dụ: `wind-host-stable` vs `wind-host-beta`).
  - **Edge profiles**: Browser user-data directory riêng biệt để cookie/session stable không bị beta can thiệp.
  - **Shared limits**: Bộ điều tiết ngân sách ($20 limit) và promotion authority nằm ở Trusted Zone (ngoài quyền can thiệp của Beta candidate).

### Yêu cầu 3: Launch Verification & Artifact Trust
- Bổ sung cơ chế launch verify:
  - Hash check gắn liền với file path và bytes được launch.
  - Kiểm tra digest trước khi kích hoạt executable. Nếu hash không khớp hoặc manifest bị sửa đổi trái phép -> từ chối launch (`LaunchVerify::Denied`).
  - Ngăn ngừa TOCTOU (Time-of-check to time-of-use): Khóa handle hoặc xác thực handle đang mở.

### Yêu cầu 4: Kiểm tra Restore & Checkpoint
- Đảm bảo quy trình backup & restore mẫu cho database/project:
  - Backup database snapshot và artifact references.
  - Restore thử sang một root mới, xác thực schema compatibility và kiểm tra không tự ý replay unobservable external effects.

### Yêu cầu 5: Bộ Test Hệ thống WP01 (Verification Suite)
- Viết mới hoặc cập nhật bộ test hệ thống (ví dụ `tests/system/wp01_foundation.rs` hoặc trong `tests/system/beta_isolation/` / `tests/system/promotion/`):
  1. `test_beta_cannot_modify_stable_digest`: Beta sửa file không làm thay đổi digest của bản stable.
  2. `test_try_write_protected_root_denied`: Cố gắng ghi vào protected root (stable, grader, promotion, secrets) bị chặn.
  3. `test_candidate_cannot_increase_budget_or_self_promote`: Candidate trong Beta không thể tự tăng budget hay tự promote lên stable.
  4. `test_launch_verification_fails_on_tampered_binary`: Binary bị sửa đổi sau khi digest được ghi nhận sẽ bị từ chối launch.
  5. `test_sample_backup_restore_to_new_root`: Backup và restore sang thư mục mới thành công và toàn vẹn.

## 5. Đầu ra bàn giao (Deliverables)
1. Các file mã nguồn được cập nhật trong `platform/wind-platform`, `apps/supervisor` hoặc các crate liên quan.
2. File test hệ thống hoàn chỉnh kiểm chứng 5 điều kiện trên.
3. Báo cáo Handover tóm tắt:
   - Files read / files modified.
   - Behavior before -> after.
   - Test results: command, exit code, test count, duration.
   - Known gaps & next step (sẵn sàng cho WP02).

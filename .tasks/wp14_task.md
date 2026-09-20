# WP14 — Release Cá Nhân v1, Installer & Hoàn Thiện (Milestone M6)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP14-RELEASE-V1-INSTALLER-OPERATIONS`
- **Milestone**: `M6 — Release cá nhân, vận hành và hoàn thiện`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §3.3 (`CODING-ACCEPT`), §5 (Resource, lịch chạy và recovery), §WP14 (dòng 591–604), §9 (Backlog coding thực chiến), §10 (Ma trận nghiệm thu trọng yếu).
  - Crate `apps/supervisor`: Quản lý lifecycle, bootstrap, health, release, promotion, rollback, updates.
  - Crate `runtime/wind-runtime`: Composition, course, schedule, evolution.
  - Môi trường máy thật: Windows 11, RTX 5060 Laptop GPU, FFmpeg 8.1.2, Blender 4.5.12 LTS, Unreal Engine 5.8.2, Unity Hub, VS Code, Edge.

---

## 2. Mục Tiêu Cốt Lõi
Hoàn thiện toàn bộ giai đoạn phát hành cá nhân v1 (**Milestone M6**):

1. **User-Scope Bundle & Dependency Detection (`bundle.rs`)**:
   - Cấu trúc `UserScopeBundle` đóng gói WindAgent cho Windows người dùng không cần quyền Admin:
     - Thư mục chuẩn: `%LOCALAPPDATA%\WindAgent` (hoặc custom directory).
     - Executables: `wind-desktop.exe`, `wind-host.exe`, `wind-router.exe`, `wind-supervisor.exe`.
     - Subdirectories: `bin/`, `config/`, `data/`, `logs/`, `backups/`, `recordings/`, `projects/`.
   - `DependencyDetector`:
     - Kiểm tra môi trường máy thật (Windows 11, GPU RTX 5060, FFmpeg 8.1.2, Edge, VS Code, Blender 4.5.12, Unreal 5.8.2, Unity Hub).
     - Xác nhận ứng dụng sau khi cài đặt chạy độc lập, **không đòi hỏi máy host phải có Rust compiler/cargo toolchain** (`does_not_require_rust_toolchain`).
   - `PrivateReleaseManifest`:
     - Phiên bản: `1.0.0`.
     - Baseline Commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`.
     - Phân loại: `ReleaseClassification::StableProductReady` (vì toàn bộ WP00..WP13 đã hoàn thành).
     - Pinned SHA-256 digests cho toàn bộ file nhị phân và artifact cấu hình.
     - `SignaturePolicy::UnsignedPrivateV1`: Tuyên bố trung thực bản release cá nhân không giả mạo publisher thương mại khi chưa có chứng thư Authenticode công khai.
   - `InstallationManager`:
     - Cài đặt vào user-scope.
     - Gỡ cài đặt (`uninstall`) tuân thủ `DataPolicy`: `KeepUserData` (bảo toàn recordings, projects, config, backups) hoặc `PurgeAllData`.

2. **Cập Nhật, Di Trú Schema & Khôi Phục Crash (`updates.rs` / `bundle.rs`)**:
   - Nâng cấp từ phiên bản cũ (v1) lên phiên bản mới (v2) với snapshot backup tự động.
   - Di trú dữ liệu / schema.
   - Giả lập crash hoặc health failure trong lúc kích hoạt bản mới -> hệ thống tự động rollback về phiên bản ổn định trước đó (`last_good_version`) và khôi phục schema cũ mà không làm hỏng dữ liệu.

3. **Vận Hành, Chẩn Đoán & Redaction Bí Mật (`runbook.rs`)**:
   - `DiagnosticExporter`:
     - Xuất báo cáo chẩn đoán trạng thái hệ thống, tài nguyên, disk space, quota router, active tasks.
     - Lọc sạch 100% secret, credential, token, cookie, password thành `[REDACTED]` (không bao giờ lộ key).
   - Xử lý 6 tình huống sự cố thực chiến (§5):
     1. Tác vụ treo (hung task) -> watchdog phát hiện và hủy an toàn.
     2. Hết quota / 429 -> park task, nhả worker slot, chờ backoff.
     3. Phiên đăng nhập hết hạn -> yêu cầu người dùng đăng nhập lại, không dump credential.
     4. Ổ đĩa gần đầy (< 10 GB) -> cảnh báo và dừng ghi video/render file lớn.
     5. Lệch phiên bản / version skew -> kiểm tra tính tương thích protocol.
     6. Provider outage -> router tự động chuyển sang model dự phòng.

4. **Đánh Giá Đối Chứng Năng Lực Coding (§3.3 `CODING-ACCEPT` - `holdout.rs`)**:
   - Bộ 12 nhiệm vụ coding holdout pilot (bug fix, refactor, feature nhỏ, test repair, multi-file change, recovery, repo onboarding, tool error handling).
   - Chấm điểm độc lập qua `GraderBoundary` (không cho phép sửa grader hay test chuẩn - AC22).
   - Tính toán tỷ lệ thành công $\ge 80\%$, chi phí token/usd, số lần cứu hộ của con người = 0, false-success = 0.

5. **Tài Liệu Support Matrix (`SUPPORT_MATRIX.md`)**:
   - Tạo file `SUPPORT_MATRIX.md` tại thư mục gốc repository mô tả đầy đủ năng lực, phiên bản và môi trường đã nghiệm thu thực tế trên máy Khoa.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Mở rộng crate `apps/supervisor/`**:
  - `src/bundle.rs`: UserScopeBundle, DependencyDetector, PrivateReleaseManifest, InstallationManager.
  - `src/runbook.rs`: OperationalRunbook, DiagnosticExporter với 100% secret redaction, 6 incident handlers.
  - `src/holdout.rs`: CodingHoldoutSuite, PilotTask, PilotGrader, HoldoutEvaluationReport.
  - Cập nhật `src/lib.rs` để re-export các kiểu dữ liệu mới.
- **Quy tắc phụ thuộc**:
  - `apps/supervisor` giữ nguyên dependencies: chỉ dùng `wind-evolution`, `wind-kernel`, `serde`, `serde_json`, `thiserror`, `std`. Không vi phạm `apps/cli/src/deps.rs`.
- **Tài liệu**:
  - Tạo `SUPPORT_MATRIX.md` tại root repo.
- **Đăng ký test target**:
  - Thêm `[[test]] name = "wp14_release_v1"` với `path = "../../tests/system/wp14_release_v1.rs"` trong `runtime/wind-runtime/Cargo.toml`.
- **Giới hạn kiến trúc**:
  - File `.rs` $\le 1000$ LOC (ưu tiên $\le 400$ LOC).
  - Không đặt tên file theo danh sách cấm (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`...).
  - Giữ nợ kiến trúc `architecture-debt.toml` = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp14_release_v1.rs`)
Đăng ký test target `wp14_release_v1` trong `runtime/wind-runtime/Cargo.toml` gồm 5 kịch bản:
1. `test_dependency_detection_and_user_scope_bundle_integrity`:
   - Kiểm tra phát hiện môi trường Windows 11 thật, xác nhận không cần Rust toolchain để chạy, verify digests của private bundle, kiểm tra signature policy `UnsignedPrivateV1`.
2. `test_clean_install_and_uninstall_data_retention_policy`:
   - Thực hiện cài đặt user-scope vào thư mục tạm, tạo project/recording data của người dùng, thực hiện uninstall với `KeepUserData` (bảo toàn data) và `PurgeAllData` (xóa sạch).
3. `test_upgrade_with_backup_and_automatic_rollback_on_health_failure`:
   - Nâng cấp từ v1 sang v2 kèm backup tự động; mô phỏng health check fail / crash giữa chừng và xác thực hệ thống tự động rollback về v1, khôi phục schema cũ.
4. `test_operational_diagnostics_and_secret_redacted_export`:
   - Tạo báo cáo chẩn đoán hệ thống khi gặp tình huống 429 quota và low disk space; xác thực 100% secret, token, key được redact an toàn thành `[REDACTED]`.
5. `test_coding_holdout_evaluation_and_support_matrix`:
   - Chạy bộ 12 pilot tasks của `CodingHoldoutSuite`, xác thực pass rate $\ge 80\%$, kiểm tra sự tồn tại và tính đầy đủ của file `SUPPORT_MATRIX.md`.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-supervisor --locked` đạt toàn bộ tests PASS.
- `cargo test -p wind-runtime --test wp14_release_v1 --locked` đạt **5/5 PASS**.
- `cargo test -p wind-architecture-tests --locked` đạt **100% PASS**.
- Tạo `SUPPORT_MATRIX.md` tại root repo.
- Tạo biên bản bàn giao `.tasks/wp14_handover.md`.

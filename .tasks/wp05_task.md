# TASK SPECIFICATION: WP05 — VS Code, Edge và Desktop Native

## 1. Thông tin nhiệm vụ
- **Task ID**: WP05-VSCODE-EDGE-DESKTOP-NATIVE
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (§8 WP05, §10 AC08, AC09, AC10) và `product-audit-eea879a-20260920/FINDINGS.md` (FND-07, FND-09).

## 2. Mục tiêu
Triển khai cơ chế tương tác native với VS Code, Edge và ứng dụng Windows:
- Thao tác VS Code có handshake, buffer revision check, không đè dirty editor của người dùng (AC08).
- Edge với persistent user-data-dir riêng, login một lần, hỗ trợ gõ text và download có receipt (khắc phục FND-07, AC10).
- Windows UIA và App Identity chặt chẽ (PID + generation + HWND), từ chối target cũ khi cửa sổ đổi focus/PID/DPI (AC09).

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **Khắc phục triệt để FND-07**: `InteractAction::Type` phải mang nội dung text; `download` phải có chính sách kiểm tra path và sinh receipt thực tế.
2. **Không ghi đè dirty buffer**: Khi phát hiện buffer bị người dùng chỉnh sửa bên ngoài, phải trả về `BufferConflict` / `NeedsAttention` (AC08).
3. **Bảo vệ Secret**: Observation và diagnostics tuyệt đối không chứa token hay secret.
4. **Giới hạn kiến trúc**: Giữ các file code production ≤ 1000 LOC.
5. Chạy `cargo check --workspace` và `cargo test` sạch trước khi bàn giao.

## 4. Các yêu cầu kỹ thuật chi tiết

### Yêu cầu 1: Sửa Browser Contract & Edge Persistent Profile (FND-07, AC10)
- Trong `integrations/wind-integration-browser`:
  - Sửa `InteractAction::Type`: Bổ sung tham số nội dung text cần nhập (ví dụ `Type(String)` hoặc field `text`).
  - Cập nhật `interact` để xử lý gõ text đúng nội dung.
  - Quản lý persistent Edge profile:
    - User-data directory riêng biệt cho từng channel (sử dụng layout từ WP01).
    - Session login tồn tại qua restart.
    - Phát hiện trạng thái hết hạn phiên -> `needs_login`.
    - Single-owner: Khóa profile, hai task đồng thời không được tranh chấp cùng một persistent profile.

### Yêu cầu 2: VS Code Bridge & Buffer Reconcile (AC08)
- Triển khai/bổ sung bridge protocol cho VS Code (e.g. `integrations/wind-integration-vscode` hoặc module trong `integrations/`):
  - Command allowlist: `open_file`, `reveal_range`, `select_text`, `apply_edits`, `save_document`, `run_terminal_command`, `get_diagnostics`.
  - Buffer revision & dirty tracking:
    - Mỗi buffer có `document_version` hoặc content hash.
    - Trước khi apply edit, kiểm tra buffer version. Nếu người dùng đã sửa file (dirty buffer mismatch) -> Trả về lỗi `BufferConflict`, không ghi đè ngầm (AC08).
    - Phân tách rõ: Soạn code trong sandbox worktree vs Trình diễn từng bước trên editor thật.

### Yêu cầu 3: Windows UIA & App Identity (AC09)
- Trong `integrations/wind-integration-desktop`:
  - Định danh cửa sổ/ứng dụng (`AppIdentity`): PID + Process start time / generation + Window Handle (HWND) + Workspace target.
  - Từ chối target cũ (`StaleTarget`): Khi cửa sổ đổi focus, process bị restart, hoặc DPI/resolution thay đổi, thao tác trước đó phải bị từ chối và yêu cầu fresh observation (AC09).
  - Hỗ trợ cơ chế User Takeover / Hotkey pause: Khi người dùng can thiệp chuột/phím, automation dừng lại có lý do.

### Yêu cầu 4: Bộ Test Hệ thống WP05 (`tests/system/wp05_native_bridges.rs`)
Viết bộ test hệ thống kiểm chứng:
1. `test_ac08_vscode_buffer_conflict_when_user_edits`: Sửa đổi ngoài agent kích hoạt BufferConflict và từ chối ghi đè.
2. `test_ac09_stale_window_target_rejected`: Đổi PID/generation/HWND làm vô hiệu hóa observation cũ.
3. `test_ac10_edge_persistent_profile_single_owner`: Persistent profile giữ session qua restart; task thứ hai cố tình chiếm cùng profile bị từ chối.
4. `test_browser_type_with_text_content_and_download_receipt`: Thao tác Type truyền đầy đủ text; download trả về receipt hợp lệ.
5. `test_observation_redacts_secrets`: Observation không bao giờ chứa thông tin nhạy cảm.

## 5. Đầu ra bàn giao (Deliverables)
1. Các file mã nguồn sửa đổi trong `integrations/wind-integration-browser`, `integrations/wind-integration-desktop`, và bridge VS Code.
2. File test hệ thống `tests/system/wp05_native_bridges.rs` đạt 100% pass.
3. Báo cáo Handover `.tasks/wp05_handover.md`.

# ADR-020 — Desktop shell: Tauri v2 (Rust) tái sử dụng view model

- Trạng thái: **accepted**
- Owner: desktop/product
- Ngày: 2026-09-23
- Giai đoạn sử dụng: P04 (desktop coding alpha)
- Nguồn: ADR-001, ADR-011, ADR-019, [desktop runtime](../architecture/desktop-runtime.md) — kế hoạch hoàn tất (acceptance v3) đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề

P04 yêu cầu Khoa mở app từ shortcut, giao coding task và xem kết quả đã verify — không
được yêu cầu chạy Cargo/terminal. Trước P04, `apps/desktop` chỉ là *contract shell*
(lib + binary dòng lệnh), không có renderer; `apps/desktop/src/lib.rs` ghi rõ Tauri chưa
được chọn. Cần chốt hướng shell trước khi viết UI.

## 2. Quyết định

1. **Shell = Tauri v2 (Rust), frontend tĩnh không bundler.** Thêm crate
   `apps/desktop-app` (`wind-desktop-app`) dùng `tauri 2` + `tauri-build`; frontend là
   HTML/CSS/JS tĩnh trong `apps/desktop-app/ui`, nạp bằng `frontendDist`. Không Node/npm,
   không bundler: build tái lập bằng `cargo build` trong workspace hiện tại.
2. **UI tái sử dụng view model `wind-desktop`.** Renderer chỉ gọi Tauri command; mọi
   projection (onboarding, mission, runs, deliverable, reconnect) đến từ
   `wind_desktop`/`wind_runtime::control`. Không viết lại logic trình bày trong JS.
3. **Renderer không sở hữu DB, scheduler hay secret.** App crate không phụ thuộc
   `rusqlite`/`wind-adapters`; mọi thao tác dữ liệu đi qua control client named pipe.
   Secret chỉ đi một chiều: UI → command → `credential_put` → OS credential store; giá
   trị không bao giờ được trả lại hay ghi log.
4. **App sở hữu lifecycle host/router.** Khi mở, app dò named pipe; nếu chưa có host thì
   spawn `wind-host.exe` (sibling) với channel + workspace đã chọn, chờ readiness có
   deadline. Nếu workspace khai báo router config (qua `WIND_ROUTER_CONFIG`, ví dụ
   config/router.json), app spawn `wind-router.exe` trước và truyền
   `WIND_ROUTER_URL` cho host. Host/router là process độc lập: đóng/crash renderer
   không dừng task (đúng ADR-001/ADR-011).
5. **Stable/beta tách namespace.** Channel (`stable`/`beta`) chọn pipe name, workspace
   data dir và badge; dùng `wind_platform::isolation::ChannelLayout` làm quy ước, không
   tự đặt tên kênh trong UI.
6. **Diagnostic export redact.** Bundle chẩn đoán gồm version/digest/health/doctor/
   dependency report + log tail đã redact; không chứa key/token/cookie.

## 3. Phương án đã cân nhắc

- **egui/eframe (Rust native)**: bác bỏ — không có WebView2/HTML, nhưng phải viết lại
  toàn bộ layout và không tận dụng được HTML/JS; Tauri đã có sẵn hướng trong kế hoạch.
- **Web UI mở bằng trình duyệt**: bác bỏ — không phải app bundle từ shortcut, khó kiểm
  soát lifecycle và quyền.
- **Tauri + Node/Vite**: bác bỏ — thêm toolchain ngoài workspace cho một UI tĩnh; vi
  phạm yêu cầu build tái lập `cargo --locked`.
- **Đặt UI vào chính `apps/desktop`**: bác bỏ — binary `wind-desktop` hiện là contract
  shell đã có evidence P00; tách crate giữ nguyên test và hash cũ, đồng thời buộc ranh
  giới dependency (app không kéo theo DB).

## 4. Hệ quả

- `cargo test --workspace --locked --all-features` giờ biên dịch thêm cây Tauri/wry;
  thời gian build tăng, đổi lại UI thật chạy được và kiểm chứng được bằng ảnh chụp.
- WebView2 runtime là prerequisite trên Windows 11 (có sẵn theo OS; app báo lỗi rõ nếu thiếu).
- Không có hot-reload frontend trong dev; UI là asset tĩnh, sửa rồi build lại.
- P14B vẫn là phase đóng gói installer/upgrade; P04 chỉ cần app bundle + shortcut.

## 5. Invariants liên quan

1, 2, 8 (authority), 20–23 (IPC/process), 33 (secret), 86–87 (canonical schema).
